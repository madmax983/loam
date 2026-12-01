//! Standalone `RocksDB` notebook and the read-only naturalist view.

use std::io::Seek as _;
use std::path::Path;

use anyhow::{Result, ensure};
use autumn_plugin_rocksdb::{AccessMode, RocksDb, RocksDbError, RocksDbPlugin};
use autumn_web::config::{AutumnConfig, ConfigError, ConfigLoader, TomlEnvConfigLoader};
use autumn_web::download::Download;
use autumn_web::prelude::*;
use serde_json::{Value, json};

use super::routes::internal;
use super::world::{ACTIVE, CENSUS, RunId, now_ms};
use super::{browser_app, views};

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
pub(super) async fn download(db: RocksDb) -> AutumnResult<Download> {
    let temp = tempfile::tempdir().map_err(AutumnError::internal_server_error)?;
    db.checkpoint(temp.path().join("notebook"))
        .await
        .map_err(RocksDbError::into_autumn)?;
    let archive = tokio::task::spawn_blocking(move || -> std::io::Result<std::fs::File> {
        // The anonymous archive lives only as long as the download's open file.
        let output = tempfile::tempfile()?;
        let zip = flate2::write::GzEncoder::new(output, flate2::Compression::fast());
        let mut tar = tar::Builder::new(zip);
        tar.append_dir_all("notebook", temp.path().join("notebook"))?;
        let mut archive = tar.into_inner()?.finish()?;
        archive.rewind()?;
        Ok(archive)
    })
    .await
    .map_err(AutumnError::internal_server_error)?
    .map_err(AutumnError::internal_server_error)?;

    Ok(
        Download::from_async_read(tokio::fs::File::from_std(archive))
            .filename("loam-notebook.tar.gz")
            .content_type("application/gzip"),
    )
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
        browser_app()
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
            .routes(routes![report, report_page])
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
async fn report_page() -> Markup {
    views::naturalist()
}
