//! Persistent transition journal shared by the conductor and the notebook.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use autumn_plugin_rocksdb::{Batch, RocksDb};
use floor::{Fate, Leaf, LeafId, Mode, Plot, Record};
use serde::{Deserialize, Serialize};

use crate::wire::Writes;

pub(super) const CENSUS: &str = "census";
pub(super) const LEDGER: &str = "ledger";
pub(super) const EVENTS: &str = "events";
pub(super) const ACTIVE: &str = "active-run";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) struct RunId {
    pub(super) id: u64,
    pub(super) mode: Mode,
    pub(super) ship_every: u64,
}

impl RunId {
    pub(super) fn key(self) -> String {
        format!("run/{:016x}/", self.id)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Meta {
    pub(super) run: RunId,
    pub(super) tick: u64,
    pub(super) next_leaf: u64,
    pub(super) primary: usize,
    pub(super) recovering: bool,
}

impl Meta {
    pub(super) const fn new(run: RunId) -> Self {
        Self {
            run,
            tick: 0,
            next_leaf: 1,
            primary: 0,
            recovering: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Tracked {
    pub(super) record: Record,
    pub(super) pending: Option<Change>,
    pub(super) last_write_ms: u64,
    pub(super) destination_write_ms: u64,
    pub(super) last_restore_ms: Option<i64>,
    pub(super) last_restore_key: Option<String>,
    pub(super) previous: Option<Plot>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) enum Change {
    Drop,
    Redden(Leaf),
    Depart(Plot),
    Land,
    Rot,
    RemoveEcho(Plot),
}

impl Tracked {
    pub(super) const fn new(plot: Plot, leaf: Leaf) -> Self {
        Self {
            record: Record::pending(plot, leaf),
            pending: Some(Change::Drop),
            last_write_ms: 0,
            destination_write_ms: 0,
            last_restore_ms: None,
            last_restore_key: None,
            previous: None,
        }
    }

    pub(super) fn mutation(&self, writes: &mut Writes) {
        match self.pending {
            Some(Change::Drop | Change::Depart(_)) => writes.puts.push(self.record.leaf),
            Some(Change::Redden(leaf)) => writes.puts.push(leaf),
            Some(Change::Land | Change::Rot | Change::RemoveEcho(_)) => {
                writes.deletes.push(self.record.leaf.key());
            }
            None => {}
        }
    }

    pub(super) const fn changed_plot(&self) -> Plot {
        match self.pending {
            Some(Change::Depart(to) | Change::RemoveEcho(to)) => to,
            _ => self.record.plot,
        }
    }

    pub(super) fn acknowledge(&mut self, at: u64) -> Result<()> {
        match self
            .pending
            .context("acknowledgement has no pending operation")?
        {
            Change::Drop => {
                self.record.settle()?;
                self.last_write_ms = at;
            }
            Change::Redden(leaf) => {
                self.record.leaf = leaf;
                self.last_write_ms = at;
            }
            Change::Depart(to) => {
                self.record.depart(to)?;
                self.destination_write_ms = at;
            }
            Change::Land => {
                let from = self.record.plot;
                self.record.land()?;
                self.previous = Some(from);
                self.last_write_ms = self.destination_write_ms;
            }
            Change::Rot => {
                self.record.compost()?;
                self.last_write_ms = at;
            }
            Change::RemoveEcho(_) => {}
        }
        self.pending = None;
        Ok(())
    }
}

pub(super) struct World {
    pub(super) meta: Meta,
    pub(super) records: BTreeMap<LeafId, Tracked>,
    dirty: BTreeSet<LeafId>,
}

impl World {
    pub(super) async fn load(db: &RocksDb, run: RunId) -> Result<Self> {
        let prefix = run.key();
        let events = db.cf(EVENTS);
        let meta = events
            .get_json(format!("{prefix}meta"))
            .await?
            .unwrap_or_else(|| Meta::new(run));
        let mut cursor = None;
        let mut records = BTreeMap::new();
        loop {
            let mut scan = events.scan().prefix(format!("{prefix}record/"));
            if let Some(after) = cursor.take() {
                scan = scan.after(after);
            }
            let page = scan.fetch().await?;
            for entry in page.entries {
                let tracked: Tracked = entry.value_as()?;
                records.insert(tracked.record.leaf.id, tracked);
            }
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        Ok(Self {
            meta,
            records,
            dirty: BTreeSet::new(),
        })
    }

    pub(super) fn allocate(&mut self, plot: Plot) -> Result<()> {
        let id = LeafId(self.meta.next_leaf);
        self.meta.next_leaf = id.0.checked_add(1).context("leaf id space exhausted")?;
        self.records
            .insert(id, Tracked::new(plot, Leaf::new(id, self.meta.tick)));
        self.dirty.insert(id);
        Ok(())
    }

    pub(super) fn touch(&mut self, id: LeafId) {
        self.dirty.insert(id);
    }

    /// Commits pending writes before HTTP and acknowledgements after HTTP.
    pub(super) async fn save(&mut self, db: &RocksDb) -> Result<()> {
        let prefix = self.meta.run.key();
        let mut batch = json_put(db.batch(), EVENTS, &format!("{prefix}meta"), &self.meta)?;
        for id in &self.dirty {
            batch = json_put(
                batch,
                EVENTS,
                &format!("{prefix}record/{:016x}", id.0),
                &self.records[id],
            )?;
        }
        batch.commit().await?;
        self.dirty.clear();
        Ok(())
    }
}

pub(super) fn json_put<T: Serialize>(
    batch: Batch,
    family: &str,
    key: &str,
    value: &T,
) -> Result<Batch> {
    Ok(batch.put_in(family, key, serde_json::to_vec(value)?))
}

pub(super) fn now_ms() -> u64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(ms).unwrap_or(u64::MAX)
}

pub(super) const fn flying_to(record: &Record) -> Option<Plot> {
    if let Fate::Airborne { to, .. } = record.fate {
        Some(to)
    } else {
        None
    }
}
