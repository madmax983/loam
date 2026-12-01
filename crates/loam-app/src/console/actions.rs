//! Serializes observer commands with journaled writes.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use floor::{Fate, LeafId, Mode, Plot};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::client::checked;
use super::hosts::Process;
use super::replica::LedgerRow;
use super::run::Run;
use super::world::{Change, EVENTS, LEDGER, flying_to, now_ms};

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Action {
    Fly,
    Pause,
    Gust,
    Kill,
    Stop,
    Freeze,
    Thaw,
    Failback,
    Compact { plot: Plot },
    Clear { plot: Plot },
    Ship { plot: Plot },
    Drop { plot: Plot, amount: usize },
    Drift { id: LeafId, to: Plot },
    Reset { mode: Mode, ship_every: u64 },
}

impl Run {
    pub(super) async fn act(&mut self, action: Action) -> Result<Value> {
        match action {
            Action::Fly => {
                self.flying = true;
                self.log("Leaf fall started").await?;
            }
            Action::Pause => {
                self.flying = false;
                self.gust = None;
                self.log("Leaf fall paused").await?;
            }
            Action::Gust => {
                self.gust = Some(Instant::now() + Duration::from_secs(30));
                self.log("Gust started with eight workers").await?;
            }
            Action::Kill => self.takeover(false, false).await?,
            Action::Stop => self.takeover(true, false).await?,
            Action::Freeze => self.takeover(false, true).await?,
            Action::Thaw => return self.thaw().await,
            Action::Failback => self.failback().await?,
            Action::Compact { plot } => {
                self.plot_command(plot, "/compact").await?;
                self.soil_cache.remove(&plot);
                self.log(&format!("Compacted {plot}")).await?;
            }
            Action::Clear { plot } => self.clear(plot).await?,
            Action::Ship { plot } => {
                let reply = self
                    .plot_command(plot, "/ship")
                    .await?
                    .json::<Value>()
                    .await?;
                self.refresh_replica().await?;
                return Ok(reply);
            }
            Action::Drop { plot, amount } => {
                ensure!(
                    (1..=256).contains(&amount),
                    "expected a drop count from 1 to 256"
                );
                ensure!(
                    self.ready(self.host_for(plot)) && !self.world.meta.recovering,
                    "{plot} is unavailable"
                );
                let first = self.world.meta.next_leaf;
                self.world.meta.tick += 1;
                for _ in 0..amount {
                    self.world.allocate(plot)?;
                }
                self.commit_plan().await?;
                self.record_census().await?;
                return Ok(json!({ "first": first, "count": amount }));
            }
            Action::Drift { id, to } => {
                let tracked = self.world.records.get(&id).context("leaf does not exist")?;
                let source = tracked.record.plot;
                ensure!(
                    tracked.record.fate == Fate::Settled
                        && tracked.pending.is_none()
                        && tracked.previous.is_none()
                        && source != to,
                    "the leaf cannot drift now"
                );
                ensure!(
                    !self.world.meta.recovering && self.ready(self.host_for(to)),
                    "{to} is unavailable"
                );
                self.world.meta.tick += 1;
                self.set_operation(id, Change::Depart(to));
                self.commit_plan().await?;
                self.record_census().await?;
                return Ok(json!({ "id": id, "from": source, "to": to }));
            }
            Action::Reset { .. } => anyhow::bail!("reset must be handled by the supervisor"),
        }
        Ok(json!({ "event": self.latest_event }))
    }

    async fn takeover(&mut self, clean: bool, freeze: bool) -> Result<()> {
        ensure!(
            self.world.meta.primary == 0 && !self.world.meta.recovering,
            "host-a is already being replaced"
        );
        if freeze {
            self.hosts.freeze(0).await?;
        } else {
            self.hosts.stop(0, clean).await?;
        }
        self.hosts.archive(2, now_ms()).await?;
        self.hosts.start(2).await?;
        self.observations[0] = None;
        self.world.meta.primary = 2;
        self.world.meta.recovering = true;
        self.soil_cache.clear();
        self.world.save(&self.notebook).await?;
        let note = if freeze {
            "Froze host-a"
        } else if clean {
            "Stopped host-a cleanly"
        } else {
            "Killed host-a"
        };
        self.log(note).await
    }

    async fn thaw(&mut self) -> Result<Value> {
        ensure!(
            self.world.meta.primary == 2 && !self.world.meta.recovering,
            "wait for host-c to take over"
        );
        self.hosts.thaw(0).await?;
        let plot = Plot::all()
            .find(|p| self.wire.route(*p).group == 0)
            .context("there is no host-a plot")?;
        let status = self
            .wire
            .request(&self.hosts, 0, plot, Method::POST, "/ship")
            .send()
            .await?
            .status();
        ensure!(
            status == StatusCode::MISDIRECTED_REQUEST,
            "the old owner answered its ship with {status}"
        );
        self.log("Thawed host-a. Its stale ship was fenced (421)")
            .await?;
        Ok(json!({ "status": status.as_u16(), "event": self.latest_event }))
    }

    async fn failback(&mut self) -> Result<()> {
        ensure!(
            self.world.meta.primary == 2 && !self.world.meta.recovering,
            "host-c is still recovering"
        );
        if self.hosts.process(0) != Process::Stopped {
            self.hosts.stop(0, false).await?;
        }
        self.hosts.stop(2, true).await?;
        self.hosts.archive(0, now_ms()).await?;
        self.hosts.start(0).await?;
        self.observations[2] = None;
        self.world.meta.primary = 0;
        self.world.meta.recovering = true;
        self.soil_cache.clear();
        self.world.save(&self.notebook).await?;
        self.log("Host-c drained. Host-a is taking back the range")
            .await
    }

    async fn clear(&mut self, plot: Plot) -> Result<()> {
        ensure!(
            self.world.meta.run.mode == Mode::Slot,
            "clear is available in slot mode"
        );
        ensure!(
            !self.flying
                && self.gust.is_none_or(|until| Instant::now() >= until)
                && !self.world.records.values().any(|tracked| {
                    flying_to(&tracked.record) == Some(plot)
                        || ((tracked.pending.is_some() || flying_to(&tracked.record).is_some())
                            && tracked.changed_plot() == plot)
                }),
            "pause and wait for the plot's flights and retries"
        );
        let visible = self
            .world
            .records
            .values()
            .filter(|tracked| {
                tracked.record.plot == plot
                    && matches!(
                        tracked.record.fate,
                        Fate::Settled | Fate::Rewound | Fate::Ghost
                    )
            })
            .map(|tracked| tracked.record.leaf.id)
            .collect::<Vec<_>>();
        for &id in &visible {
            self.set_operation(id, Change::Rot);
        }
        self.world.save(&self.notebook).await?;
        self.plot_command(plot, "/clear").await?;
        for id in visible {
            if let Some(tracked) = self.world.records.get_mut(&id) {
                tracked.acknowledge(now_ms())?;
                self.world.touch(id);
            }
        }
        self.world.save(&self.notebook).await?;
        self.log(&format!("Cleared {plot}'s tenant scope")).await
    }

    pub(super) async fn plot_view(&mut self, plot: Plot) -> Result<Value> {
        let key = &self.wire.route(plot).key;
        let rows = self
            .notebook
            .cf(LEDGER)
            .scan()
            .prefix(format!("{}{key}/", self.world.meta.run.key()))
            .limit(100)
            .fetch()
            .await?;
        let mut generations = rows
            .entries
            .iter()
            .map(autumn_plugin_rocksdb::Entry::value_as::<LedgerRow>)
            .collect::<Result<Vec<_>, _>>()?;
        let mut after = rows.next;
        while let Some(cursor) = after {
            let page = self
                .notebook
                .cf(LEDGER)
                .scan()
                .prefix(format!("{}{key}/", self.world.meta.run.key()))
                .after(cursor)
                .limit(100)
                .fetch()
                .await?;
            generations.extend(
                page.entries
                    .iter()
                    .map(autumn_plugin_rocksdb::Entry::value_as::<LedgerRow>)
                    .collect::<Result<Vec<_>, _>>()?,
            );
            after = page.next;
        }
        generations.sort_unstable_by(|a, b| b.manifest.order().cmp(&a.manifest.order()));
        generations.truncate(8);
        if self.world.meta.run.mode == Mode::Tenant
            && self.ready(self.host_for(plot))
            && !self.world.meta.recovering
            && self
                .soil_cache
                .get(&plot)
                .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(1))
        {
            let profile = self
                .wire
                .soil(&self.hosts, self.host_for(plot), plot)
                .await?;
            self.soil_cache.insert(plot, (Instant::now(), profile));
        }
        let soil = self.soil_cache.get(&plot).map(|(_, soil)| soil);
        Ok(json!({ "plot": plot, "database": key, "soil": soil, "generations": generations }))
    }

    pub(super) async fn log(&mut self, description: &str) -> Result<()> {
        self.latest_event = description.to_owned();
        let key = format!("{}event/{:016x}", self.world.meta.run.key(), now_ms());
        self.notebook
            .cf(EVENTS)
            .put_json(
                key,
                &json!({ "tick": self.world.meta.tick, "event": description }),
            )
            .await?;
        Ok(())
    }

    async fn plot_command(&self, plot: Plot, route: &str) -> Result<reqwest::Response> {
        let host = self.host_for(plot);
        ensure!(
            self.ready(host) && !self.world.meta.recovering,
            "{plot} is restoring"
        );
        checked(
            self.wire
                .request(&self.hosts, host, plot, Method::POST, route)
                .send()
                .await?,
        )
        .await
    }
}
