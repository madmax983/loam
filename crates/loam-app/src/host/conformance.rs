//! Runs Autumn’s engine conformance checks with the lab’s `RocksDB` settings.

use std::future::{Future, ready};

use autumn_plugin_rocksdb::{Entry, RocksDb};
use autumn_web::config::{DatabaseConfig, DatabaseFleetConfig};
use autumn_web::db::create_pool;
use autumn_web::fleet_layout::{FleetDbKey, FleetMode};
use autumn_web::plugin_conformance::CheckStatus;
use autumn_web::plugin_conformance::fleet::{FleetFixture, run_fleet_conformance};

use super::{DRIFT, Fleet, FleetError, FsPath, RocksDbEngine, RocksDbFleetConfig, replica_for};

struct Fixture {
    mode: FleetMode,
    template: RocksDbFleetConfig,
}

impl FleetFixture for Fixture {
    type Engine = RocksDbEngine;

    fn fleet(
        &self,
        config: DatabaseFleetConfig,
    ) -> impl Future<Output = Result<Fleet, String>> + Send {
        ready(self.build(config).map_err(|error| error.to_string()))
    }

    async fn write(&self, handle: &RocksDb, value: &str) -> Result<(), String> {
        let family = handle.cf(DRIFT);
        let count = family
            .scan()
            .prefix("kit/")
            .fetch()
            .await
            .map_err(|e| e.to_string())?
            .entries
            .len();
        family
            .put_json(format!("kit/{count:016x}"), value)
            .await
            .map_err(|e| e.to_string())
    }

    async fn read(&self, handle: &RocksDb) -> Result<Vec<String>, String> {
        handle
            .cf(DRIFT)
            .scan()
            .prefix("kit/")
            .fetch()
            .await
            .map_err(|e| e.to_string())?
            .entries
            .iter()
            .map(Entry::value_as::<String>)
            .collect::<Result<_, _>>()
            .map_err(|error| error.to_string())
    }

    async fn restore(&self, fleet: &Fleet, key: &FleetDbKey) -> Option<Result<(), FleetError>> {
        Some(fleet.restore_latest(key).await)
    }
}

impl Fixture {
    fn build(&self, mut config: DatabaseFleetConfig) -> anyhow::Result<Fleet> {
        use anyhow::Context as _;
        config.mode = self.mode;
        let parent = FsPath::new(&config.root)
            .parent()
            .context("conformance run lacks a parent directory")?;
        let pool = create_pool(&DatabaseConfig {
            url: Some(format!(
                "sqlite://{}",
                parent.join("control.sqlite").display()
            )),
            ..Default::default()
        })?
        .context("conformance control database is unavailable")?;
        let replica = replica_for(&parent.join("replica"), pool, false)?;
        let engine = self.template.engine();
        let fleet = Fleet::with_engine(&config, engine)?;
        fleet
            .install_replication(replica)
            .map_err(|_| anyhow::anyhow!("replication attached twice"))?;
        Ok(fleet)
    }
}

#[tokio::test]
async fn both_lab_storage_modes_pass_the_autumn_engine_kit() -> anyhow::Result<()> {
    let template = include_str!("../../../../host.toml")
        .replace("{{mode}}", "tenant")
        .replace("{{port}}", "3000")
        .replace("{{owner}}", "host-a")
        .replace("{{slots}}", "0-8191")
        .replace("{{ship_every}}", "5");
    let settings = template.parse::<toml::Table>()?;
    let section = settings["rocksdb_fleet"]
        .as_table()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing fleet section"))?;
    let template = RocksDbFleetConfig::from_table("rocksdb_fleet", section)?;
    for mode in [FleetMode::Tenant, FleetMode::Slot] {
        let scratch = tempfile::tempdir()?;
        let fixture = Fixture {
            mode,
            template: template.clone(),
        };
        let report = run_fleet_conformance("Loam", &fixture, scratch.path()).await;
        assert!(
            report
                .checks
                .iter()
                .all(|check| check.status == CheckStatus::Pass),
            "{mode:?}: {}",
            report.to_text_report()
        );
    }
    Ok(())
}
