//! The observer's immutable view of one conductor cycle.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use floor::{Census, Fate, LeafId, Plot, census};
use serde::Serialize;

use crate::wire::Telemetry;

use super::hosts::Process;
use super::world::{RunId, World};

#[derive(Debug, Serialize)]
pub(super) struct PlotFrame {
    pub(super) plot: Plot,
    pub(super) host: &'static str,
    pub(super) ready: bool,
    pub(super) open: bool,
    pub(super) leaves: usize,
    pub(super) mean_hue: u64,
    pub(super) lost: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct HostFrame {
    pub(super) name: &'static str,
    pub(super) process: Process,
    pub(super) status: Option<Telemetry>,
}

#[derive(Debug, Serialize)]
pub(super) struct Flight {
    pub(super) id: LeafId,
    pub(super) from: Plot,
    pub(super) to: Plot,
    pub(super) since_ms: u64,
    pub(super) witnessed: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct Loss {
    pub(super) id: LeafId,
    pub(super) plot: Plot,
    pub(super) last_write_ms: u64,
    pub(super) last_generation_ms: Option<i64>,
    pub(super) database: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct Metrics {
    pub(super) peak_resident_bytes: u64,
    pub(super) timeouts: u64,
    pub(super) write_retries: u64,
    pub(super) wrong_host: u64,
    pub(super) tick_p95_ms: u64,
    pub(super) samples: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct Frame {
    pub(super) run: RunId,
    pub(super) tick: u64,
    pub(super) flying: bool,
    pub(super) gust_ms: u64,
    pub(super) recovering: bool,
    pub(super) headcount: Census,
    pub(super) drops: usize,
    pub(super) flights: Vec<Flight>,
    pub(super) losses: Vec<Loss>,
    pub(super) plots: Vec<PlotFrame>,
    pub(super) hosts: Vec<HostFrame>,
    pub(super) metrics: Metrics,
    pub(super) latest_event: String,
}

pub(super) struct Population {
    pub(super) headcount: Census,
    pub(super) visible: BTreeMap<Plot, (usize, u64)>,
    pub(super) losses: Vec<Loss>,
    pub(super) lost_by_plot: BTreeMap<Plot, usize>,
    pub(super) flights: Vec<Flight>,
}

impl Population {
    pub(super) fn from_world(world: &World) -> Self {
        let mut population = Self {
            headcount: census(world.records.values().map(|tracked| &tracked.record)),
            visible: BTreeMap::new(),
            losses: Vec::new(),
            lost_by_plot: BTreeMap::new(),
            flights: Vec::new(),
        };
        for tracked in world.records.values() {
            let record = &tracked.record;
            match &record.fate {
                Fate::Pending | Fate::Composted => {}
                Fate::Lost => {
                    *population.lost_by_plot.entry(record.plot).or_default() += 1;
                    population.losses.push(Loss {
                        id: record.leaf.id,
                        plot: record.plot,
                        last_write_ms: tracked.last_write_ms,
                        last_generation_ms: tracked.last_restore_ms,
                        database: tracked.last_restore_key.clone(),
                    });
                }
                Fate::Airborne { to, generation } => population.flights.push(Flight {
                    id: record.leaf.id,
                    from: record.plot,
                    to: *to,
                    since_ms: tracked.destination_write_ms,
                    witnessed: generation.is_some(),
                }),
                Fate::Settled | Fate::Rewound | Fate::Ghost => {
                    let count = population.visible.entry(record.plot).or_default();
                    count.0 += 1;
                    count.1 += u64::from(record.leaf.hue);
                }
            }
        }
        population
    }
}

pub(super) fn p95(samples: &VecDeque<u64>) -> u64 {
    let mut sorted = samples.iter().copied().collect::<Vec<_>>();
    sorted.sort_unstable();
    let index = (sorted.len() * 95).div_ceil(100).saturating_sub(1);
    sorted.get(index).copied().unwrap_or_default()
}

pub(super) fn observed_open(hosts: &[HostFrame]) -> BTreeSet<&str> {
    hosts
        .iter()
        .filter_map(|host| host.status.as_ref())
        .flat_map(|status| status.open_keys.iter().map(String::as_str))
        .collect()
}
