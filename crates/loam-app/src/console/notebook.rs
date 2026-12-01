//! Standalone `RocksDB` notebook and the read-only naturalist view.

use std::convert::Infallible;
use std::path::Path;

use anyhow::{Result, ensure};
use autumn_plugin_rocksdb::{AccessMode, RocksDb, RocksDbError, RocksDbPlugin};
use autumn_web::config::{AutumnConfig, ConfigError, ConfigLoader, TomlEnvConfigLoader};
use autumn_web::prelude::*;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::{Html, Response};
use futures::StreamExt as _;
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use super::routes::internal;
use super::world::{ACTIVE, CENSUS, RunId, now_ms};

const VERSION: &[u8] = b"1";
const KEY: &[u8] = b"schema_version";

pub(super) fn plugin(root: &Path, read_only: bool) -> RocksDbPlugin {
    let path = root.join("notebook");
    let plugin = RocksDbPlugin::new().configure(move |cfg| {
        cfg.path = path.to_string_lossy().into_owned();
        if read_only {
            cfg.access_mode = AccessMode::ReadOnly;
            cfg.cache = false;
            cfg.sessions = false;
        }
    });
    if read_only {
        plugin
    } else {
        plugin.setup(|db| {
            if db.get(KEY)?.is_none() {
                db.put(KEY, VERSION)?;
            }
            Ok(())
        })
    }
}

pub(super) async fn check_schema(db: &RocksDb) -> Result<()> {
    let found = db.with_db(|raw| raw.get(KEY)).await?;
    ensure!(
        found.as_deref() == Some(VERSION),
        "notebook schema version does not match this binary"
    );
    Ok(())
}

#[get("/notebook/download")]
#[public]
pub(super) async fn download(db: RocksDb) -> AutumnResult<Response> {
    let temp = tempfile::tempdir().map_err(AutumnError::internal_server_error)?;
    let checkpoint = temp.path().join("notebook");
    db.checkpoint(&checkpoint)
        .await
        .map_err(RocksDbError::into_autumn)?;
    let archive = temp.path().join("loam-notebook.tar.gz");
    let file = archive.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let output = std::fs::File::create(file)?;
        let zip = flate2::write::GzEncoder::new(output, flate2::Compression::fast());
        let mut tar = tar::Builder::new(zip);
        tar.append_dir_all("notebook", checkpoint)?;
        tar.into_inner()?.finish()?;
        Ok(())
    })
    .await
    .map_err(AutumnError::internal_server_error)?
    .map_err(internal)?;
    let input = tokio::fs::File::open(archive)
        .await
        .map_err(AutumnError::internal_server_error)?;

    let stream = futures::stream::unfold(
        (ReaderStream::new(input), temp),
        |(mut reader, temp)| async move {
            let next = reader.next().await?;
            Some((next, (reader, temp)))
        },
    );
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/gzip"
            .parse()
            .map_err(AutumnError::internal_server_error)?,
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        "attachment; filename=loam-notebook.tar.gz"
            .parse()
            .map_err(AutumnError::internal_server_error)?,
    );
    Ok(response)
}

struct ReaderConfig(u16);

impl ConfigLoader for ReaderConfig {
    async fn load(&self) -> Result<AutumnConfig, ConfigError> {
        let mut config = TomlEnvConfigLoader::default().load().await?;
        config.server.port = self.0;
        "127.0.0.1".clone_into(&mut config.server.host);
        Ok(config)
    }
}

#[derive(Clone)]
struct FixedReport(Value);

pub(super) async fn naturalist() -> Result<()> {
    let port = std::env::var("LOAM_NATURALIST_PORT").map_or(Ok(3001), |value| value.parse())?;
    Box::pin(
        autumn_web::app()
            .with_config_loader(ReaderConfig(port))
            .plugin(plugin(&super::lab_root(), true))
            .on_startup(|state| async move {
                let db = RocksDb::from_state(&state).ok_or_else(|| {
                    AutumnError::service_unavailable_msg("notebook is unavailable")
                })?;
                check_schema(&db).await.map_err(internal)?;
                let run: Option<RunId> = db
                    .get_json(ACTIVE)
                    .await
                    .map_err(RocksDbError::into_autumn)?;
                let prefix = run.map(RunId::key);
                let rows = if let Some(prefix) = prefix {
                    let mut cursor = None;
                    let mut latest = None;
                    loop {
                        let mut scan = db.cf(CENSUS).scan().prefix(&prefix).limit(100);
                        if let Some(after) = cursor.take() {
                            scan = scan.after(after);
                        }
                        let page = scan.fetch().await.map_err(RocksDbError::into_autumn)?;
                        if let Some(entry) = page.entries.last() {
                            latest = Some(
                                entry
                                    .value_as::<Value>()
                                    .map_err(RocksDbError::into_autumn)?,
                            );
                        }
                        cursor = page.next;
                        if cursor.is_none() {
                            break;
                        }
                    }
                    latest
                } else {
                    None
                };
                state.insert_extension(FixedReport(
                    json!({ "as_of_open_ms": now_ms(), "run": run, "census": rows }),
                ));
                Ok(())
            })
            .routes(routes![report, report_page, report_script])
            .run(),
    )
    .await;
    Ok(())
}

fn fixed(state: &AppState) -> Result<std::sync::Arc<FixedReport>, AutumnError> {
    state.extension::<FixedReport>().ok_or_else(|| {
        AutumnError::service_unavailable_msg("naturalist has not opened the notebook")
    })
}

#[get("/api/report")]
#[public]
async fn report(State(state): State<AppState>) -> AutumnResult<Json<Value>> {
    Ok(Json(fixed(&state)?.0.clone()))
}

#[get("/")]
#[public]
async fn report_page() -> Result<Html<&'static str>, Infallible> {
    Ok(Html(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><title>Loam · Naturalist</title>
    <meta name="viewport" content="width=device-width,initial-scale=1">
    <main><h1>Naturalist’s notebook</h1><p id="stamp">Reading the open snapshot…</p><pre id="data"></pre></main>
    <script src="/report.js" defer></script></html>"#,
    ))
}

#[get("/report.js")]
#[public]
async fn report_script() -> impl axum::response::IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        r"
fetch('/api/report').then(r => r.json()).then(report => {
    document.querySelector('#stamp').textContent = 'As of open · ' + new Date(report.as_of_open_ms).toLocaleString();
    document.querySelector('#data').textContent = JSON.stringify(report.census, null, 2);
}).catch(() => { document.querySelector('#stamp').textContent = 'The notebook could not be read.'; });
",
    )
}
