//! Compares restored data against the persistent expected-write journal.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use floor::{Fate, Leaf, LeafId, Plot};
use futures::{StreamExt as _, TryStreamExt as _, stream};

use super::run::Run;
use super::world::{Change, Tracked, flying_to, now_ms};

impl Run {
    /// Reconciles the prior owner’s plots before opening the range to mutations.
    pub(super) async fn reconcile(&mut self) -> Result<()> {
        let mut needed = BTreeSet::new();
        let mut affected = Vec::new();
        for (&id, tracked) in &self.world.records {
            if tracked.record.fate == Fate::Lost {
                continue;
            }
            let plots = [
                Some(tracked.record.plot),
                flying_to(&tracked.record),
                tracked.previous,
            ];
            if plots
                .into_iter()
                .flatten()
                .any(|plot| self.wire.route(plot).group == 0)
            {
                needed.extend(plots.into_iter().flatten());
                affected.push(id);
            }
        }
        let run: &Self = self;
        let existing = stream::iter(needed)
            .map(|plot| async move {
                let (leaves, epoch) = run
                    .wire
                    .all_leaves(&run.hosts, run.host_for(plot), plot)
                    .await?;
                ensure!(epoch.is_some(), "recovered plot {plot} has no epoch");
                Ok::<_, anyhow::Error>((plot, leaves))
            })
            .buffer_unordered(8)
            .try_collect::<Vec<_>>()
            .await?
            .into_iter()
            .flat_map(|(plot, leaves)| leaves.into_iter().map(move |leaf| ((plot, leaf.id), leaf)))
            .collect::<BTreeMap<_, _>>();

        for id in affected {
            let Some(tracked) = self.world.records.get_mut(&id) else {
                continue;
            };
            let source = tracked.record.plot;
            let route = self.wire.route(source);
            let generation_ms = self
                .manifests
                .get(&route.key)
                .and_then(|versions| versions.last())
                .map(|m| m.created_ms);
            if compare(tracked, &existing)? {
                tracked.last_restore_ms = generation_ms;
                tracked.last_restore_key = Some(route.key.clone());
                self.world.touch(id);
            }
        }
        self.world.meta.recovering = false;
        self.world.save(&self.notebook).await?;
        self.latest_event = format!(
            "{} restored its range",
            self.hosts.name(self.world.meta.primary)
        );
        Ok(())
    }
}

fn compare(tracked: &mut Tracked, existing: &BTreeMap<(Plot, LeafId), Leaf>) -> Result<bool> {
    let plot = tracked.record.plot;
    let leaf = tracked.record.leaf;
    let here = existing.get(&(plot, leaf.id));
    let former = tracked.previous.and_then(|previous| {
        existing
            .get(&(previous, leaf.id))
            .map(|value| (previous, value))
    });

    if let Some(to) = flying_to(&tracked.record) {
        let there = existing.get(&(to, leaf.id));
        if there == Some(&leaf) {
            return Ok(false);
        }
        if let Some(value) = here {
            tracked.record.restore(if *value == leaf {
                Fate::Settled
            } else {
                Fate::Rewound
            })?;
            tracked.record.leaf = *value;
            tracked.pending = None;
            return Ok(true);
        }
        if let Some(value) = there {
            // A rewound destination is the only remaining copy. The source is already absent.
            tracked.record.restore(Fate::Rewound)?;
            tracked.record.plot = to;
            tracked.record.leaf = *value;
            tracked.last_write_ms = tracked.destination_write_ms;
        } else {
            tracked.record.restore(Fate::Lost)?;
        }
        tracked.pending = None;
        return Ok(true);
    }

    match (tracked.record.fate.clone(), here, former) {
        (Fate::Composted, None, None) | (Fate::Pending, None, _) => return Ok(false),
        (Fate::Pending, Some(_), _) => tracked.acknowledge(now_ms())?,
        (Fate::Composted, Some(value), _) => {
            tracked.record.restore(Fate::Ghost)?;
            tracked.record.leaf = *value;
        }
        (Fate::Composted, None, Some((previous, value))) => {
            tracked.record.restore(Fate::Ghost)?;
            tracked.record.plot = previous;
            tracked.record.leaf = *value;
            tracked.previous = None;
        }
        (_, Some(value), duplicate) => {
            if *value != leaf {
                tracked.record.restore(Fate::Rewound)?;
                tracked.record.leaf = *value;
            }
            if let Some((previous, _)) = duplicate
                && tracked.pending.is_none()
            {
                tracked.pending = Some(Change::RemoveEcho(previous));
            }
        }
        (_, None, Some((previous, value))) => {
            tracked.record.restore(Fate::Rewound)?;
            tracked.record.plot = previous;
            tracked.record.leaf = *value;
            tracked.previous = None;
            tracked.pending = None;
        }
        (_, None, None) => {
            if matches!(tracked.pending, Some(Change::Rot)) {
                tracked.acknowledge(now_ms())?;
            } else {
                tracked.record.restore(Fate::Lost)?;
                tracked.pending = None;
            }
        }
    }
    Ok(true)
}
