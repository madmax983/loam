//! Shared loopback protocol for plots and the observer.

use floor::Leaf;
use serde::{Deserialize, Serialize};

pub(super) const LITTER: &str = "litter";
pub(super) const DRIFT: &str = "drift";
pub(super) const REPLICA_ROOT: &str = "loam";
pub(super) const TENANT_HEADER: &str = "x-tenant-id";

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(super) struct Writes {
    pub(super) puts: Vec<Leaf>,
    pub(super) deletes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Rake {
    pub(super) leaves: Vec<Leaf>,
    pub(super) after: Option<String>,
    pub(super) epoch: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Soil {
    pub(super) files: Vec<Sst>,
    pub(super) families: Vec<Family>,
    pub(super) epoch: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Sst {
    pub(super) family: String,
    pub(super) name: String,
    pub(super) bytes: usize,
    pub(super) level: i32,
    pub(super) entries: u64,
    pub(super) tombstones: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Family {
    pub(super) name: String,
    pub(super) memtable_bytes: u64,
    pub(super) sst_bytes: u64,
    pub(super) live_data_estimate_bytes: u64,
    pub(super) pending_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Telemetry {
    pub(super) open: usize,
    pub(super) open_keys: Vec<String>,
    pub(super) resident_bytes: u64,
    pub(super) max_resident_bytes: u64,
    pub(super) closes_total: u64,
    pub(super) ship_mode: String,
    pub(super) rpo_secs: Option<u64>,
    pub(super) epoch: Option<u64>,
    pub(super) files: Option<usize>,
}
