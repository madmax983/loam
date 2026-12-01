//! Observer HTTP and SSE routes.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Error;
use autumn_plugin_rocksdb::{RocksDb, RocksDbResultExt as _};
use autumn_web::prelude::*;
use axum::{
    extract::State,
    http::header,
    response::{Html, IntoResponse},
};
use floor::Plot;
use futures::{Stream, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::actions::Action;
use super::world::{CENSUS, EVENTS};
use super::{Lab, Work, replica, run_directory};

pub(super) fn internal(error: Error) -> AutumnError {
    tracing::warn!(%error, "observer request failed");
    AutumnError::internal_server_error(std::io::Error::other(error))
}

fn lab(state: &AppState) -> AutumnResult<Arc<Lab>> {
    state
        .extension::<Lab>()
        .ok_or_else(|| AutumnError::service_unavailable_msg("the conductor has not started"))
}

#[get("/")]
#[public]
pub(super) async fn index(token: CsrfToken) -> Html<String> {
    Html(include_str!("index.html").replace("{{csrf}}", token.token()))
}

#[get("/loam.css")]
#[public]
pub(super) async fn style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("loam.css"),
    )
}

#[get("/loam.js")]
#[public]
pub(super) async fn script() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("loam.js"),
    )
}

#[get("/api/state")]
#[public]
pub(super) async fn state(State(state): State<AppState>) -> AutumnResult<Json<Value>> {
    let lab = lab(&state)?;
    let frame = lab.frames.borrow();
    Ok(Json(
        serde_json::to_value(&**frame).map_err(AutumnError::internal_server_error)?,
    ))
}

#[get("/api/feed")]
#[public]
pub(super) async fn feed(
    State(state): State<AppState>,
) -> AutumnResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let updates = lab(&state)?.frames.clone();
    let shutdown = state.shutdown_token();
    let events = stream::unfold(
        (updates, true, shutdown),
        |(mut stream, first, shutdown)| async move {
            if !first {
                tokio::select! {
                    () = shutdown.cancelled() => return None,
                    result = stream.changed() => result.ok()?,
                }
            }
            let frame = stream.borrow_and_update().clone();
            let payload = serde_json::to_string(&*frame).ok()?;
            Some((
                Ok(Event::default().data(payload)),
                (stream, false, shutdown),
            ))
        },
    );
    Ok(Sse::new(events).keep_alive(axum::response::sse::KeepAlive::default()))
}

#[post("/api/action")]
#[public]
pub(super) async fn action(
    State(state): State<AppState>,
    Json(action): Json<Action>,
) -> AutumnResult<Json<Value>> {
    let response = lab(&state)?
        .request(Work::Action(action))
        .await
        .map_err(|e| AutumnError::conflict_msg(e.to_string()))?;
    Ok(Json(response))
}

#[get("/api/plots/{plot}")]
#[public]
pub(super) async fn inspect(
    State(state): State<AppState>,
    Path(plot): Path<Plot>,
) -> AutumnResult<Json<Value>> {
    Ok(Json(
        lab(&state)?
            .request(Work::Inspect(plot))
            .await
            .map_err(internal)?,
    ))
}

#[derive(Deserialize)]
pub(super) struct Page {
    after: Option<String>,
    limit: Option<usize>,
    from: Option<u64>,
    through: Option<u64>,
}

#[get("/api/plots/{plot}/rake")]
#[public]
pub(super) async fn rake(
    State(state): State<AppState>,
    Path(plot): Path<Plot>,
    Query(page): Query<Page>,
) -> AutumnResult<Json<Value>> {
    let payload = lab(&state)?
        .request(Work::Rake(plot, page.after, page.limit.unwrap_or(24)))
        .await
        .map_err(internal)?;
    Ok(Json(payload))
}

#[get("/api/notebook/timeline")]
#[public]
pub(super) async fn timeline(
    State(state): State<AppState>,
    db: RocksDb,
    Query(query): Query<Page>,
) -> AutumnResult<Json<Value>> {
    let run = lab(&state)?.frames.borrow().run;
    let prefix = run.key();
    let mut scan = db
        .cf(CENSUS)
        .scan()
        .prefix(&prefix)
        .limit(query.limit.unwrap_or(20).clamp(1, 100));
    if let Some(from) = query.from {
        scan = scan.start(format!("{prefix}{from:016x}"));
    }
    if let Some(end) = query.through.and_then(|n| n.checked_add(1)) {
        scan = scan.end(format!("{prefix}{end:016x}"));
    }
    if let Some(after) = query.after {
        scan = scan.after(after);
    }
    let page = scan.fetch().await.or_http()?;
    let entries = page
        .entries
        .iter()
        .map(autumn_plugin_rocksdb::Entry::value_as::<Value>)
        .collect::<Result<Vec<_>, _>>()
        .or_http()?;
    let after = page
        .next
        .map(String::from_utf8)
        .transpose()
        .map_err(AutumnError::internal_server_error)?;
    Ok(Json(json!({ "entries": entries, "after": after })))
}

#[get("/api/notebook/serves")]
#[public]
pub(super) async fn serves(
    State(state): State<AppState>,
    db: RocksDb,
) -> AutumnResult<Json<Value>> {
    let run = lab(&state)?.frames.borrow().run;
    let prefix = format!("{}serve/", run.key());
    let mut cursor = None;
    let mut epochs = BTreeMap::<(Plot, u64), BTreeSet<String>>::new();
    loop {
        let mut scan = db.cf(EVENTS).scan().prefix(&prefix).limit(100);
        if let Some(after) = cursor.take() {
            scan = scan.after(after);
        }
        let page = scan.fetch().await.or_http()?;
        for entry in page.entries {
            for (plot, host, epoch) in entry.value_as::<Vec<(Plot, String, u64)>>().or_http()? {
                epochs.entry((plot, epoch)).or_default().insert(host);
            }
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    let overlaps = epochs.values().filter(|hosts| hosts.len() > 1).count();
    Ok(Json(
        json!({ "served_plot_epochs": epochs.len(), "overlaps": overlaps }),
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Audit {
    counted_at_ms: u64,
    databases: usize,
    generations: usize,
    shipped_bytes: u64,
    reshipped_sst_bytes: u64,
}

#[cached(ttl = "2s", result)]
async fn audit_replica(path: PathBuf) -> Result<Audit, String> {
    let manifests = replica::scan(path).await.map_err(|e| e.to_string())?;
    let rows = replica::ledger(&manifests);
    Ok(Audit {
        counted_at_ms: super::world::now_ms(),
        databases: manifests.len(),
        generations: rows.len(),
        shipped_bytes: rows.iter().map(|row| row.totals.shipped_bytes).sum(),
        reshipped_sst_bytes: rows.iter().map(|row| row.totals.reshipped_sst_bytes).sum(),
    })
}

#[get("/api/notebook/audit")]
#[public]
pub(super) async fn audit(State(state): State<AppState>) -> AutumnResult<Json<Value>> {
    let lab = lab(&state)?;
    let id = lab.frames.borrow().run;
    let path = run_directory(&lab.root, id)
        .join("shared/replica")
        .join(crate::wire::REPLICA_ROOT);
    let report = audit_replica(path)
        .await
        .map_err(AutumnError::internal_server_error_msg)?;
    Ok(Json(
        serde_json::to_value(report).map_err(AutumnError::internal_server_error)?,
    ))
}

#[derive(Deserialize)]
pub(super) struct Preference {
    view: String,
}

#[get("/api/notebook/view")]
#[public]
pub(super) async fn view(session: Session) -> Json<Value> {
    Json(json!({ "view": session.get("loam_view").await.unwrap_or_else(|| "leaves".into()) }))
}

#[post("/api/notebook/view")]
#[public]
pub(super) async fn choose_view(
    session: Session,
    Json(preference): Json<Preference>,
) -> AutumnResult<Json<Value>> {
    if !matches!(preference.view.as_str(), "leaves" | "owners") {
        return Err(AutumnError::bad_request_msg("unknown floor view"));
    }
    session.insert("loam_view", &preference.view).await;
    Ok(Json(json!({ "view": preference.view })))
}
