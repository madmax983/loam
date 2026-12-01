//! Leaf values and mutually exclusive census outcomes.

use serde::{Deserialize, Serialize};

use crate::Plot;

/// Identity allocated once for a leaf and preserved across all writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LeafId(pub u64);

/// Species determine colour and lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Species {
    /// Fast-rotting birch.
    Birch,
    /// Medium-lived maple.
    Maple,
    /// Slow-rotting oak.
    Oak,
}

impl Species {
    /// Returns the age in ticks at which the leaf composts.
    #[must_use]
    pub const fn lifetime(self) -> u64 {
        match self {
            Self::Birch => 160,
            Self::Maple => 240,
            Self::Oak => 320,
        }
    }

    const fn start_hue(self) -> u16 {
        match self {
            Self::Birch => 57,
            Self::Maple => 38,
            Self::Oak => 28,
        }
    }
}

/// The versioned portion of a leaf value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leaf {
    /// Identity retained by overwrites and drift.
    pub id: LeafId,
    /// Species selected at allocation.
    pub species: Species,
    /// Hue in degrees.
    pub hue: u16,
    /// Tick at allocation.
    pub fall_tick: u64,
    /// Latest content revision, expressed as a conductor tick.
    pub revision: u64,
}

impl Leaf {
    /// Creates a deterministic leaf for a unique allocation.
    #[must_use]
    pub const fn new(id: LeafId, tick: u64) -> Self {
        let species = match id.0 % 3 {
            0 => Species::Birch,
            1 => Species::Maple,
            _ => Species::Oak,
        };
        Self {
            id,
            species,
            hue: species.start_hue(),
            fall_tick: tick,
            revision: tick,
        }
    }

    /// Returns a revision with an age-dependent hue.
    #[must_use]
    pub fn reddened(self, tick: u64) -> Self {
        let shift = u16::try_from(tick.saturating_sub(self.fall_tick) / 8).unwrap_or(u16::MAX);
        Self {
            hue: self.species.start_hue().saturating_sub(shift),
            revision: tick,
            ..self
        }
    }

    /// Sorts chronologically even after moving a leaf to a new plot.
    #[must_use]
    pub fn key(self) -> String {
        format!("leaf/{:016x}/{:016x}", self.fall_tick, self.id.0)
    }
}

/// One state for each allocated leaf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Fate {
    /// The initial write awaits acknowledgement.
    Pending,
    /// The leaf is visible at its plot.
    Settled,
    /// Both plots may hold a copy during a move.
    Airborne {
        /// Plot receiving the copy.
        to: Plot,
        /// Committed generation containing that copy, once confirmed.
        generation: Option<String>,
    },
    /// The leaf's rot or clear deletion was acknowledged.
    Composted,
    /// The replica restored an older revision or position.
    Rewound,
    /// The replica restored a leaf whose deletion was unshipped.
    Ghost,
    /// The expected leaf was absent after restoration.
    Lost,
}

/// A leaf and its current authoritative location and fate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Plot that owns the leaf until a flight lands.
    pub plot: Plot,
    /// Expected value, excluding the storage-only pigment.
    pub leaf: Leaf,
    /// Exclusive state used by the census.
    pub fate: Fate,
}

/// The requested transition fails its precondition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the leaf cannot make this transition")]
pub struct TransitionError;

impl Record {
    /// Records a drop before its first I/O attempt.
    #[must_use]
    pub const fn pending(plot: Plot, leaf: Leaf) -> Self {
        Self {
            plot,
            leaf,
            fate: Fate::Pending,
        }
    }

    /// Acknowledges the initial insertion.
    ///
    /// # Errors
    /// Returns an error unless the leaf is pending.
    pub fn settle(&mut self) -> Result<(), TransitionError> {
        if self.fate != Fate::Pending {
            return Err(TransitionError);
        }
        self.fate = Fate::Settled;
        Ok(())
    }

    /// Records an acknowledged copy to a different plot.
    ///
    /// # Errors
    /// Returns an error unless the leaf is settled and the destination differs.
    pub fn depart(&mut self, to: Plot) -> Result<(), TransitionError> {
        if self.fate != Fate::Settled || to == self.plot {
            return Err(TransitionError);
        }
        self.fate = Fate::Airborne {
            to,
            generation: None,
        };
        Ok(())
    }

    /// Attaches evidence obtained from a published destination checkpoint.
    ///
    /// # Errors
    /// Returns an error if the leaf is not flying to this plot at this revision.
    pub fn witness(
        &mut self,
        plot: Plot,
        revision: u64,
        generation: &str,
    ) -> Result<(), TransitionError> {
        let Fate::Airborne {
            to,
            generation: witness,
        } = &mut self.fate
        else {
            return Err(TransitionError);
        };
        if *to != plot || self.leaf.revision != revision || generation.is_empty() {
            return Err(TransitionError);
        }
        *witness = Some(generation.to_owned());
        Ok(())
    }

    /// Moves the authoritative plot after source deletion was acknowledged.
    ///
    /// # Errors
    /// Returns an error until the destination checkpoint has been confirmed.
    pub fn land(&mut self) -> Result<(), TransitionError> {
        let Fate::Airborne {
            to,
            generation: Some(_),
        } = self.fate
        else {
            return Err(TransitionError);
        };
        self.plot = to;
        self.fate = Fate::Settled;
        Ok(())
    }

    /// Acknowledges deletion of a leaf that was visible at its plot.
    ///
    /// # Errors
    /// Returns an error for pending, flying, lost or already composted leaves.
    pub fn compost(&mut self) -> Result<(), TransitionError> {
        if !matches!(self.fate, Fate::Settled | Fate::Rewound | Fate::Ghost) {
            return Err(TransitionError);
        }
        self.fate = Fate::Composted;
        Ok(())
    }

    /// Records a restore comparison for the current plot.
    ///
    /// # Errors
    /// Returns an error if the outcome is not a restore outcome or the leaf is lost.
    pub fn restore(&mut self, fate: Fate) -> Result<(), TransitionError> {
        if self.fate == Fate::Lost
            || !matches!(
                fate,
                Fate::Settled | Fate::Rewound | Fate::Ghost | Fate::Lost
            )
        {
            return Err(TransitionError);
        }
        self.fate = fate;
        Ok(())
    }
}

/// Count of allocated leaves by exclusive fate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Census {
    /// Awaiting write acknowledgement.
    pub pending: usize,
    /// At their expected location and revision.
    pub settled: usize,
    /// Crossing between plots.
    pub airborne: usize,
    /// Deleted by the conductor or observer.
    pub composted: usize,
    /// Restored from an older location or revision.
    pub rewound: usize,
    /// Visible again after restoration.
    pub ghost: usize,
    /// Absent from all candidate sites after recovery.
    pub lost: usize,
}

impl Census {
    /// Returns the number of distinct allocated ids represented by this census.
    #[must_use]
    pub const fn total(self) -> usize {
        self.pending
            + self.settled
            + self.airborne
            + self.composted
            + self.rewound
            + self.ghost
            + self.lost
    }
}

/// Counts records once each. Callers supply one record per allocated id.
#[must_use]
pub fn census<'a>(records: impl IntoIterator<Item = &'a Record>) -> Census {
    let mut count = Census::default();
    for record in records {
        match record.fate {
            Fate::Pending => count.pending += 1,
            Fate::Settled => count.settled += 1,
            Fate::Airborne { .. } => count.airborne += 1,
            Fate::Composted => count.composted += 1,
            Fate::Rewound => count.rewound += 1,
            Fate::Ghost => count.ghost += 1,
            Fate::Lost => count.lost += 1,
        }
    }
    count
}
