//! Autumn host routes backed by the fleet plugin's actual request extractor.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autumn_plugin_rocksdb::fleet::{
    FleetRocksDb, RocksDbEngine, RocksDbFleetConfig, RocksDbFleetPlugin,
};
use autumn_plugin_rocksdb::{RocksDbError, RocksDbResultExt as _, rocksdb};
use autumn_web::db::fleet::{DatabaseFleet, FleetError};
use autumn_web::db::fleet_replication::{FLEET_REPLICATION_INDICATOR, FleetReplication};
use autumn_web::db::fleet_tombstones::FleetTombstones;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::StatusCode;
use autumn_web::replication::{FileDestination, ReplicationSettings};
use autumn_web::tenancy::Tenant;
use floor::Leaf;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::wire::{DRIFT, Family, LITTER, REPLICA_ROOT, Rake, Soil, Sst, Telemetry, Writes};

type Fleet = DatabaseFleet<RocksDbEngine>;

pub(super) async fn run() {
    Box::pin(
        autumn_web::app()
            .plugin(RocksDbFleetPlugin::new())
            .on_startup(install_replica)
            .routes(routes![rake, write, soil, compact, ship, clear, status])
            .run(),
    )
    .await;
}

/// Attaches Autumn's generation lifecycle to the plugin-owned fleet.
async fn install_replica(state: AppState) -> AutumnResult<()> {
    let fleet = fleet(&state)?;
    let control = state.pool().cloned().ok_or_else(|| {
        AutumnError::internal_server_error_msg("the host needs a shared control database")
    })?;
    let config =
        RocksDbFleetConfig::resolve("rocksdb_fleet").map_err(AutumnError::internal_server_error)?;
    let replication = replica_for(
        FsPath::new("../shared/replica"),
        control,
        config.fleet.restore_missing,
    )
    .map_err(AutumnError::internal_server_error)?;
    fleet
        .install_replication(Arc::clone(&replication))
        .map_err(|_| {
            AutumnError::internal_server_error_msg("replication has already been installed")
        })?;
    state
        .health_indicator_registry()
        .register(
            FLEET_REPLICATION_INDICATOR,
            autumn_web::actuator::IndicatorGroup::HealthOnly,
            replication.indicator(),
        )
        .map_err(AutumnError::internal_server_error_msg)?;
    Ok(())
}

fn replica_for(
    path: &FsPath,
    control: autumn_web::db::Pool<autumn_web::db::RuntimeConnection>,
    restore_missing: bool,
) -> Result<Arc<FleetReplication>, autumn_web::replication::destination::DestinationError> {
    let destination = FileDestination::new(path)?;
    let clock: Arc<dyn autumn_web::time::ClockSource> = Arc::new(autumn_web::time::SystemClock);
    Ok(Arc::new(
        FleetReplication::new(
            Arc::new(destination),
            ReplicationSettings {
                database_path: PathBuf::new(),
                root: REPLICA_ROOT.to_owned(),
                sync_interval: Duration::from_secs(1),
                snapshot_interval: Duration::from_hours(1),
                max_wal_bytes: 4 * 1024 * 1024,
                retention: Duration::from_hours(1),
                verify_interval: None,
            },
            Duration::from_secs(15),
            restore_missing,
            Arc::clone(&clock),
        )
        .with_tombstones(Arc::new(FleetTombstones::new(control, clock)))
        .with_final_flush(Duration::from_secs(25))
        .with_ship_workers(4),
    ))
}

fn fleet(state: &AppState) -> AutumnResult<Arc<Fleet>> {
    state
        .extension::<Fleet>()
        .ok_or_else(|| AutumnError::service_unavailable_msg("the RocksDB fleet has not started"))
}

fn fleet_error(error: FleetError) -> AutumnError {
    let status = error.http_status();
    AutumnError::internal_server_error(error).with_status(status)
}

#[derive(Deserialize)]
struct Cursor {
    after: Option<String>,
    limit: Option<usize>,
}

#[get("/plot")]
#[public]
async fn rake(db: FleetRocksDb, Query(cursor): Query<Cursor>) -> AutumnResult<Json<Rake>> {
    let mut scan = db
        .cf(LITTER)
        .scan()
        .prefix("leaf/")
        .limit(cursor.limit.unwrap_or(100));
    if let Some(after) = cursor.after {
        scan = scan.after(after);
    }
    let page = scan.fetch().await.or_http()?;
    let leaves = page
        .entries
        .iter()
        .map(autumn_plugin_rocksdb::Entry::value_as)
        .collect::<Result<_, _>>()
        .or_http()?;
    Ok(Json(Rake {
        leaves,
        after: page
            .next
            .map(String::from_utf8)
            .transpose()
            .map_err(AutumnError::internal_server_error)?,
        epoch: db.epoch().map(autumn_web::lock::FencingToken::get),
    }))
}

#[derive(Serialize)]
struct Pigmented {
    #[serde(flatten)]
    leaf: Leaf,
    pigment: String,
}

/// Gives the workload ~1 KiB values with enough entropy to survive compression.
fn pigmented(leaf: Leaf) -> Pigmented {
    let mut random = leaf.id.0.wrapping_add(0x9e37_79b9);
    let pigment = (0..896)
        .map(|_| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            char::from(b'!' + u8::try_from(random % 90).unwrap_or_default())
        })
        .collect();
    Pigmented { leaf, pigment }
}

#[post("/plot")]
#[public]
async fn write(db: FleetRocksDb, Json(writes): Json<Writes>) -> AutumnResult<Json<Value>> {
    if writes.puts.len() + writes.deletes.len() > 512
        || writes.deletes.iter().any(|key| !key.starts_with("leaf/"))
    {
        return Err(AutumnError::bad_request_msg(
            "expected up to 512 leaf mutations",
        ));
    }
    let mut batch = db.batch();
    for leaf in writes.puts {
        let key = leaf.key();
        let bytes =
            serde_json::to_vec(&pigmented(leaf)).map_err(AutumnError::internal_server_error)?;
        batch = batch
            .put_in(LITTER, &key, bytes)
            .put_in(DRIFT, &key, leaf.revision.to_be_bytes());
    }
    for key in writes.deletes {
        batch = batch.delete_in(LITTER, &key).delete_in(DRIFT, &key);
    }
    batch.commit().await.or_http()?;
    Ok(Json(
        json!({ "epoch": db.epoch().map(autumn_web::lock::FencingToken::get) }),
    ))
}

#[get("/soil")]
#[public]
async fn soil(db: FleetRocksDb) -> AutumnResult<Json<Soil>> {
    let epoch = db.epoch().map(autumn_web::lock::FencingToken::get);
    let profile = db
        .with_db(move |raw| {
            let mut families = Vec::new();
            for name in [LITTER, DRIFT] {
                if let Some(cf) = raw.cf_handle(name) {
                    let property = |key| {
                        raw.property_int_value_cf(cf, key)
                            .map(Option::unwrap_or_default)
                    };
                    families.push(Family {
                        name: name.to_owned(),
                        memtable_bytes: property("rocksdb.cur-size-all-mem-tables")?,
                        sst_bytes: property("rocksdb.live-sst-files-size")?,
                        live_data_estimate_bytes: property("rocksdb.estimate-live-data-size")?,
                        pending_bytes: property("rocksdb.estimate-pending-compaction-bytes")?,
                    });
                }
            }
            let files = raw
                .live_files()?
                .into_iter()
                .map(|file| Sst {
                    family: file.column_family_name,
                    name: file.name,
                    bytes: file.size,
                    level: file.level,
                    entries: file.num_entries,
                    tombstones: file.num_deletions,
                })
                .collect();
            Ok(Soil {
                files,
                families,
                epoch,
            })
        })
        .await
        .map_err(raw_error)?;
    Ok(Json(profile))
}

#[post("/compact")]
#[public]
async fn compact(db: FleetRocksDb) -> AutumnResult<StatusCode> {
    db.with_db(|raw| {
        for name in [LITTER, DRIFT] {
            if let Some(cf) = raw.cf_handle(name) {
                raw.flush_cf(cf)?;
                let mut options = rocksdb::CompactOptions::default();
                options.set_bottommost_level_compaction(rocksdb::BottommostLevelCompaction::Force);
                raw.compact_range_cf_opt(cf, None::<&[u8]>, None::<&[u8]>, &options);
            }
        }
        Ok(())
    })
    .await
    .map_err(raw_error)?;
    Ok(StatusCode::NO_CONTENT)
}

fn raw_error(error: RocksDbError) -> AutumnError {
    match error {
        RocksDbError::NotSupported { .. } => {
            AutumnError::bad_request_msg("raw soil is available in tenant mode")
        }
        other => other.into_autumn(),
    }
}

#[post("/ship")]
#[public]
async fn ship(State(state): State<AppState>, db: FleetRocksDb) -> AutumnResult<Json<Value>> {
    let report = fleet(&state)?
        .ship_now(db.key())
        .await
        .map_err(fleet_error)?;
    Ok(Json(json!(report)))
}

#[post("/clear")]
#[public]
async fn clear(State(state): State<AppState>, Tenant(tenant): Tenant) -> AutumnResult<Json<Value>> {
    if fleet(&state)?.mode() != autumn_web::fleet_layout::FleetMode::Slot {
        return Err(AutumnError::bad_request_msg(
            "clear is available in slot mode",
        ));
    }
    let removed = FleetRocksDb::delete_tenant(&state, &tenant)
        .await
        .map_err(fleet_error)?;
    Ok(Json(json!({ "removed": removed })))
}

#[get("/status")]
#[public]
async fn status(State(state): State<AppState>) -> AutumnResult<Json<Telemetry>> {
    let fleet = fleet(&state)?;
    let fleet_stats = fleet.stats();
    let epoch = fleet
        .ownership()
        .into_iter()
        .flat_map(|ownership| ownership.held())
        .map(|(_, epoch)| epoch.get())
        .max();
    let keys = fleet.open_keys();
    let files = tokio::fs::read_dir("/dev/fd").await.ok();
    let files = if let Some(mut entries) = files {
        let mut count = 0;
        while entries.next_entry().await.ok().flatten().is_some() {
            count += 1;
        }
        Some(count)
    } else {
        None
    };
    Ok(Json(Telemetry {
        open: fleet_stats.open,
        open_keys: keys
            .iter()
            .map(autumn_web::fleet_layout::FleetDbKey::name)
            .collect(),
        resident_bytes: fleet_stats.resident_bytes,
        max_resident_bytes: fleet_stats.max_resident_bytes,
        closes_total: fleet_stats.closes_total,
        ship_mode: fleet_stats.ship_mode.to_owned(),
        rpo_secs: fleet_stats.rpo_secs,
        epoch,
        files,
    }))
}

#[cfg(test)]
mod conformance;
