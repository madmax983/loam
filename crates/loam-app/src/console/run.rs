//! Executes one experiment and publishes immutable observer frames.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use autumn_plugin_rocksdb::RocksDb;
use floor::{Fate, Generation, Leaf, LeafId, Mode, Plot};
use futures::{StreamExt as _, stream};
use serde_json::json;
use tokio::task::JoinHandle;

use crate::wire::{Telemetry, Writes};

use super::client::{HostResponse, Wire};
use super::frame::{Frame, HostFrame, Metrics, PlotFrame, Population, p95};
use super::hosts::{Hosts, Process};
use super::replica::{self, LedgerRow, Manifests};
use super::world::{CENSUS, Change, EVENTS, LEDGER, RunId, World, flying_to, json_put, now_ms};

struct Witness {
    generation: Generation,
    checks: Vec<(Plot, Leaf)>,
    found: Result<BTreeSet<LeafId>>,
}

type Requests = Vec<(Plot, Option<String>, Leaf)>;

pub(super) struct Run {
    pub(super) hosts: Hosts,
    pub(super) wire: Wire,
    pub(super) world: World,
    pub(super) notebook: RocksDb,
    pub(super) flying: bool,
    pub(super) gust: Option<Instant>,
    pub(super) manifests: Manifests,
    pub(super) latest_event: String,
    pub(super) observations: [Option<Telemetry>; 3],
    pub(super) soil_cache: BTreeMap<Plot, (Instant, crate::wire::Soil)>,
    checked: BTreeMap<LeafId, String>,
    witness_job: Option<JoinHandle<Vec<Witness>>>,
    replica_job: Option<JoinHandle<Result<Manifests>>>,
    ledger_seen: BTreeSet<String>,
    served: BTreeMap<(Plot, u64), &'static str>,
    metrics: Metrics,
    timings: VecDeque<u64>,
    refresh_at: Instant,
}

impl Run {
    pub(super) async fn open(notebook: RocksDb, hosts: Hosts, id: RunId) -> Result<Self> {
        let world = World::load(&notebook, id).await?;
        let mut run = Self {
            hosts,
            wire: Wire::new(id.mode)?,
            world,
            notebook,
            flying: false,
            gust: None,
            manifests: Manifests::new(),
            latest_event: "Waiting for the host leases".into(),
            observations: [None, None, None],
            soil_cache: BTreeMap::new(),
            checked: BTreeMap::new(),
            witness_job: None,
            replica_job: None,
            ledger_seen: BTreeSet::new(),
            served: BTreeMap::new(),
            metrics: Metrics::default(),
            timings: VecDeque::new(),
            refresh_at: Instant::now(),
        };
        run.hosts.start(run.world.meta.primary).await?;
        run.hosts.start(1).await?;
        Ok(run)
    }

    pub(super) fn host_for(&self, plot: Plot) -> usize {
        if self.wire.route(plot).group == 0 {
            self.world.meta.primary
        } else {
            1
        }
    }

    pub(super) fn ready(&self, host: usize) -> bool {
        self.observations[host]
            .as_ref()
            .is_some_and(|status| status.epoch.is_some())
    }

    fn writable(&self, plot: Plot) -> bool {
        let group = self.wire.route(plot).group;
        (group != 0 || !self.world.meta.recovering) && self.ready(self.host_for(plot))
    }

    pub(super) async fn refresh_hosts(&mut self) {
        let running = [0, 1, 2].map(|i| self.hosts.process(i) == Process::Running);
        let wire = &self.wire;
        let hosts = &self.hosts;
        let readings = futures::future::join_all(running.into_iter().enumerate().map(
            |(i, running)| async move {
                if running {
                    wire.status(hosts, i).await.ok()
                } else {
                    None
                }
            },
        ))
        .await;
        for (observation, telemetry) in self.observations.iter_mut().zip(readings) {
            if let Some(sample) = &telemetry {
                self.metrics.peak_resident_bytes =
                    self.metrics.peak_resident_bytes.max(sample.resident_bytes);
            }
            *observation = telemetry;
        }
        if self.latest_event == "Waiting for the host leases"
            && self.ready(self.world.meta.primary)
            && self.ready(1)
        {
            "The floor is ready".clone_into(&mut self.latest_event);
        }
    }

    pub(super) async fn refresh_replica(&mut self) -> Result<()> {
        if let Some(stale) = self.replica_job.take() {
            stale.abort();
        }
        let manifests = replica::scan(self.hosts.replica()).await?;
        self.install_manifests(manifests).await
    }

    async fn poll_replica(&mut self, time_to_refresh: bool) -> Result<()> {
        if self
            .replica_job
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            && let Some(job) = self.replica_job.take()
        {
            self.install_manifests(job.await??).await?;
        }
        if time_to_refresh && self.replica_job.is_none() {
            self.replica_job = Some(tokio::spawn(replica::scan(self.hosts.replica())));
        }
        Ok(())
    }

    async fn install_manifests(&mut self, manifests: Manifests) -> Result<()> {
        self.manifests = manifests;
        let mut batch = self.notebook.batch();
        let mut new = Vec::new();
        for row in replica::ledger(&self.manifests) {
            let key = self.ledger_key(&row);
            if !self.ledger_seen.contains(&key) {
                batch = json_put(batch, LEDGER, &key, &row)?;
                new.push(key);
            }
        }
        if !new.is_empty() {
            batch.commit().await?;
            self.ledger_seen.extend(new);
        }
        Ok(())
    }

    fn ledger_key(&self, row: &LedgerRow) -> String {
        format!(
            "{}{}/{}",
            self.world.meta.run.key(),
            row.key,
            row.manifest.generation
        )
    }

    /// Services evidence and retries even while leaf fall is paused.
    pub(super) async fn cycle(&mut self) -> Result<()> {
        let start = Instant::now();
        let time_to_refresh = start >= self.refresh_at;
        if time_to_refresh {
            self.refresh_hosts().await;
            self.refresh_at = Instant::now() + Duration::from_secs(1);
        }
        self.poll_replica(time_to_refresh).await?;
        if self.world.meta.recovering && self.ready(self.world.meta.primary) {
            self.refresh_replica().await?;
            self.reconcile().await?;
        }
        let gust = self
            .gust
            .and_then(|until| until.checked_duration_since(start))
            .map(|remaining| (remaining.as_millis() / 7500).min(3));
        let awake = self.flying
            || gust.is_some()
            || self
                .world
                .records
                .values()
                .any(|r| r.pending.is_some() || flying_to(&r.record).is_some());
        if awake {
            let before_evidence = Instant::now();
            self.world.meta.tick += 1;
            self.confirm_flights().await?;
            let before_plan = Instant::now();
            self.plan(gust)?;
            let before_commit = Instant::now();
            self.commit_plan().await?;
            let after_commit = Instant::now();
            if after_commit.duration_since(start) >= Duration::from_millis(100) {
                tracing::debug!(
                    tick = self.world.meta.tick,
                    refresh_ms = before_evidence.duration_since(start).as_millis(),
                    evidence_ms = before_plan.duration_since(before_evidence).as_millis(),
                    plan_ms = before_commit.duration_since(before_plan).as_millis(),
                    commit_ms = after_commit.duration_since(before_commit).as_millis(),
                    "slow conductor tick"
                );
            }
            if self.world.meta.tick.is_multiple_of(4) && (self.flying || gust.is_some()) {
                let duration = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                self.timings.push_back(duration);
                if self.timings.len() > 256 {
                    self.timings.pop_front();
                }
                self.metrics.tick_p95_ms = p95(&self.timings);
                self.metrics.samples = self.timings.len();
            }
            self.record_census().await?;
        }
        Ok(())
    }

    pub(super) async fn record_census(&self) -> Result<()> {
        let population = Population::from_world(&self.world);
        let key = format!("{}{:016x}", self.world.meta.run.key(), self.world.meta.tick);
        self.notebook
            .cf(CENSUS)
            .put_json(
                key,
                &json!({
                    "tick": self.world.meta.tick,
                    "at_ms": now_ms(),
                    "headcount": population.headcount,
                    "metrics": self.metrics,
                }),
            )
            .await?;
        Ok(())
    }

    fn plan(&mut self, gust: Option<u128>) -> Result<()> {
        if gust.is_some() || self.flying {
            let busy = self
                .world
                .records
                .values()
                .filter(|tracked| tracked.pending.is_some())
                .map(super::world::Tracked::changed_plot)
                .collect::<BTreeSet<_>>();
            let tick = self.world.meta.tick;
            for plot in Plot::all() {
                if busy.contains(&plot) || !self.writable(plot) {
                    continue;
                }
                let quiet = quiet_turn(plot, tick);
                // A Gust works through four cohorts so the other plots can go idle.
                let count = gust.map_or_else(
                    || usize::from(quiet) * 6,
                    |cohort| usize::from(u128::from(plot.column() % 4) == cohort) * 96,
                );
                for _ in 0..count {
                    self.world.allocate(plot)?;
                }
            }
        }
        self.plan_aging(gust.is_none());
        Ok(())
    }

    fn plan_aging(&mut self, quiet: bool) {
        let mut work = Vec::new();
        let tick = self.world.meta.tick;
        let mut wind = self.flying;
        for (&id, tracked) in &self.world.records {
            let record = &tracked.record;
            if tracked.pending.is_some() || !self.writable(record.plot) {
                continue;
            }
            let action = match &record.fate {
                Fate::Airborne {
                    generation: Some(_),
                    ..
                } => Some(Change::Land),
                Fate::Settled | Fate::Ghost | Fate::Rewound
                    if self.flying && quiet && quiet_turn(record.plot, tick) =>
                {
                    let age = tick.saturating_sub(record.leaf.fall_tick);
                    let next = if id.0.is_multiple_of(2) {
                        record.plot.east()
                    } else {
                        record.plot.west()
                    };
                    if age >= record.leaf.species.lifetime() {
                        Some(Change::Rot)
                    } else if wind
                        && age > 6
                        && age < 45
                        && id.0.is_multiple_of(29)
                        && tracked.previous.is_none()
                        && record.fate == Fate::Settled
                        && self.writable(next)
                    {
                        wind = false;
                        Some(Change::Depart(next))
                    } else if tick.saturating_sub(record.leaf.revision) >= 24 {
                        Some(Change::Redden(record.leaf.reddened(tick)))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(action) = action {
                work.push((id, action));
            }
        }
        for (id, action) in work {
            self.set_operation(id, action);
        }
    }

    pub(super) fn set_operation(&mut self, id: LeafId, operation: Change) {
        if let Some(record) = self.world.records.get_mut(&id) {
            record.pending = Some(operation);
            self.world.touch(id);
        }
    }

    pub(super) async fn commit_plan(&mut self) -> Result<()> {
        self.world.save(&self.notebook).await?;
        let writes = self.pending_batches();
        let wire = &self.wire;
        let hosts = &self.hosts;
        let results = stream::iter(writes)
            .map(|(plot, host, ids, writes)| async move {
                let result = wire.write(hosts, host, plot, &writes).await;
                (plot, host, ids, result)
            })
            .buffer_unordered(8)
            .collect::<Vec<_>>()
            .await;
        let mut serve = Vec::new();
        for (plot, host, ids, result) in results {
            match result {
                Ok(Some(epoch)) => {
                    let name = self.hosts.name(host);
                    ensure!(
                        self.served
                            .insert((plot, epoch), name)
                            .is_none_or(|old| old == name),
                        "{plot} served under epoch {epoch} by two hosts"
                    );
                    serve.push((plot, name, epoch));
                    for id in ids {
                        if let Some(tracked) = self.world.records.get_mut(&id) {
                            tracked.acknowledge(now_ms())?;
                            self.world.touch(id);
                        }
                    }
                }
                Ok(None) => anyhow::bail!("{plot} answered without its ownership epoch"),
                Err(error) => {
                    self.metrics.write_retries += 1;
                    if let Some(response) = error.downcast_ref::<HostResponse>() {
                        match response.status.as_u16() {
                            421 => self.metrics.wrong_host += 1,
                            504 => self.metrics.timeouts += 1,
                            _ => {}
                        }
                    }
                    tracing::debug!(%plot, %error, "queued an idempotent leaf retry");
                }
            }
        }
        self.world.save(&self.notebook).await?;
        if !serve.is_empty() {
            let key = format!(
                "{}serve/{:016x}",
                self.world.meta.run.key(),
                self.world.meta.tick
            );
            self.notebook.cf(EVENTS).put_json(key, &serve).await?;
        }
        Ok(())
    }

    fn pending_batches(&self) -> Vec<(Plot, usize, Vec<LeafId>, Writes)> {
        let mut by_plot = BTreeMap::<Plot, Vec<LeafId>>::new();
        for (&id, r) in &self.world.records {
            if r.pending.is_some() && self.writable(r.changed_plot()) {
                by_plot.entry(r.changed_plot()).or_default().push(id);
            }
        }
        let mut result = Vec::new();
        for (plot, ids) in by_plot {
            // One request per plot keeps the ordering of retries independent of worker timing.
            let ids = ids.into_iter().take(512).collect::<Vec<_>>();
            let mut writes = Writes::default();
            for id in &ids {
                self.world.records[id].mutation(&mut writes);
            }
            result.push((plot, self.host_for(plot), ids, writes));
        }
        result
    }

    /// Starts checkpoint reads and adopts completed evidence without delaying leaf writes.
    async fn confirm_flights(&mut self) -> Result<()> {
        if self
            .witness_job
            .as_ref()
            .is_some_and(|job| !job.is_finished())
        {
            return Ok(());
        }
        if let Some(job) = self.witness_job.take() {
            for witness in job.await? {
                self.adopt(witness)?;
            }
        }
        let mut pending = BTreeMap::<String, (Generation, Requests)>::new();
        for tracked in self.world.records.values() {
            let Fate::Airborne {
                to,
                generation: None,
            } = tracked.record.fate
            else {
                continue;
            };
            let route = self.wire.route(to);
            let Some(generation) = self
                .manifests
                .get(&route.key)
                .and_then(|versions| versions.last())
            else {
                continue;
            };
            let leaf = tracked.record.leaf;
            if self.checked.get(&leaf.id) == Some(&generation.generation) {
                continue;
            }
            let tenant = (self.world.meta.run.mode == Mode::Slot).then(|| route.tenant.clone());
            pending
                .entry(route.key.clone())
                .or_insert_with(|| (generation.clone(), Vec::new()))
                .1
                .push((to, tenant, leaf));
        }
        if pending.is_empty() {
            return Ok(());
        }
        let root = self.hosts.replica();
        self.witness_job = Some(tokio::spawn(async move {
            stream::iter(pending)
                .map(|(key, (generation, checks))| {
                    let replica = root.clone();
                    async move {
                        let pairs = checks
                            .iter()
                            .map(|(_, tenant, leaf)| (tenant.clone(), *leaf))
                            .collect();
                        let found =
                            replica::witnessed(replica, key, generation.clone(), pairs).await;
                        let checks = checks
                            .into_iter()
                            .map(|(plot, _, leaf)| (plot, leaf))
                            .collect();
                        Witness {
                            generation,
                            checks,
                            found,
                        }
                    }
                })
                .buffer_unordered(4)
                .collect()
                .await
        }));
        Ok(())
    }

    fn adopt(&mut self, witness: Witness) -> Result<()> {
        let found = match witness.found {
            Ok(found) => found,
            Err(error) => {
                tracing::debug!(%error, "could not open destination checkpoint evidence");
                return Ok(());
            }
        };
        for (plot, leaf) in witness.checks {
            if let Some(tracked) = self.world.records.get_mut(&leaf.id)
                && tracked.record.leaf == leaf
                && matches!(tracked.record.fate, Fate::Airborne { to, generation: None } if to == plot)
            {
                self.checked
                    .insert(leaf.id, witness.generation.generation.clone());
                if found.contains(&leaf.id) {
                    tracked
                        .record
                        .witness(plot, leaf.revision, &witness.generation.generation)?;
                    self.world.touch(leaf.id);
                }
            }
        }
        Ok(())
    }

    pub(super) fn frame(&mut self) -> Frame {
        let hosts = (0..3)
            .map(|index| HostFrame {
                name: self.hosts.name(index),
                process: self.hosts.process(index),
                status: self.observations[index].clone(),
            })
            .collect::<Vec<_>>();
        let open = super::frame::observed_open(&hosts);
        let population = Population::from_world(&self.world);
        let plots = Plot::all()
            .map(|plot| {
                let host = self.host_for(plot);
                let (leaves, hue) = population.visible.get(&plot).copied().unwrap_or_default();
                PlotFrame {
                    plot,
                    host: self.hosts.name(host),
                    ready: self.writable(plot),
                    open: open.contains(self.wire.route(plot).key.as_str()),
                    leaves,
                    mean_hue: hue
                        .checked_div(u64::try_from(leaves).unwrap_or(u64::MAX))
                        .unwrap_or(45),
                    lost: population
                        .lost_by_plot
                        .get(&plot)
                        .copied()
                        .unwrap_or_default(),
                }
            })
            .collect();
        Frame {
            run: self.world.meta.run,
            tick: self.world.meta.tick,
            flying: self.flying,
            gust_ms: self
                .gust
                .and_then(|until| until.checked_duration_since(Instant::now()))
                .map_or(0, |remaining| {
                    u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX)
                }),
            recovering: self.world.meta.recovering,
            headcount: population.headcount,
            drops: self.world.records.len(),
            flights: population.flights,
            losses: population.losses,
            plots,
            hosts,
            metrics: self.metrics.clone(),
            latest_event: self.latest_event.clone(),
        }
    }
}

/// Coalesces routine rewrites and rot with the plot's leaf-fall batch.
const fn quiet_turn(plot: Plot, tick: u64) -> bool {
    (tick + plot.column() as u64).is_multiple_of(12)
}
