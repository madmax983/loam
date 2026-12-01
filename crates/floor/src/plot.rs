//! Grid coordinates and Autumn-compatible tenant routing.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

/// Plots across one row.
pub const WIDTH: u8 = 12;
/// Rows in the floor.
pub const HEIGHT: u8 = 8;
const HALF: u16 = 8192;

/// A physical coordinate independent of storage mode.
///
/// ```
/// # use floor::Plot;
/// let plot = Plot::new(0, 0).unwrap();
/// assert_eq!(plot.east().name(), "plot-1-0");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Plot {
    col: u8,
    row: u8,
}

/// Indicates a noncanonical or out-of-bounds plot id.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
#[error("expected a plot id between plot-0-0 and plot-11-7")]
pub struct InvalidPlot;

/// Selects how plots map to `RocksDB` databases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Each plot has its own database.
    #[default]
    Tenant,
    /// Tenant scopes share eight databases.
    Slot,
}

impl Mode {
    /// Returns the spelling that Autumn expects in TOML.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tenant => "tenant",
            Self::Slot => "slot",
        }
    }
}

impl Plot {
    /// Validates zero-based coordinates against the floor dimensions.
    #[must_use]
    pub const fn new(col: u8, row: u8) -> Option<Self> {
        if col < WIDTH && row < HEIGHT {
            Some(Self { col, row })
        } else {
            None
        }
    }

    /// Iterates the floor in display order.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..HEIGHT).flat_map(|row| (0..WIDTH).map(move |col| Self { col, row }))
    }

    /// Returns the zero-based column within the floor.
    #[must_use]
    pub const fn column(self) -> u8 {
        self.col
    }

    /// Formats the canonical logical plot id.
    #[must_use]
    pub fn name(self) -> String {
        self.to_string()
    }

    /// Returns the neighbouring plot, wrapping around the east edge.
    #[must_use]
    pub const fn east(self) -> Self {
        Self {
            col: (self.col + 1) % WIDTH,
            ..self
        }
    }

    /// Returns the neighbouring plot, wrapping around the west edge.
    #[must_use]
    pub const fn west(self) -> Self {
        Self {
            col: (self.col + WIDTH - 1) % WIDTH,
            ..self
        }
    }

    /// Returns the Autumn slot of the canonical tenant-mode id.
    #[must_use]
    pub fn tenant_slot(self) -> u16 {
        routing_slot(&self.name())
    }

    /// Chooses one of four shared databases within this plot's ownership half.
    #[must_use]
    pub fn meadow_slot(self) -> u16 {
        let half = if self.tenant_slot() < HALF { 0 } else { HALF };
        half + u16::from((self.col + self.row) % 4)
    }

    /// Derives a unique alias that routes to the plot's shared database.
    #[must_use]
    pub fn slot_tenant(self) -> String {
        let target = self.meadow_slot();
        let prefix = format!("{self}-");
        let mut nonce = 0_u32;
        loop {
            let alias = format!("{prefix}{nonce:x}");
            if routing_slot(&alias) == target {
                return alias;
            }
            nonce = nonce.wrapping_add(1);
        }
    }
}

impl fmt::Display for Plot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "plot-{}-{}", self.col, self.row)
    }
}

impl FromStr for Plot {
    type Err = InvalidPlot;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let (col, row) = name
            .strip_prefix("plot-")
            .and_then(|part| part.split_once('-'))
            .ok_or(InvalidPlot)?;
        let plot = Self::new(
            col.parse().map_err(|_| InvalidPlot)?,
            row.parse().map_err(|_| InvalidPlot)?,
        )
        .ok_or(InvalidPlot)?;
        (plot.name() == name).then_some(plot).ok_or(InvalidPlot)
    }
}

impl TryFrom<String> for Plot {
    type Error = InvalidPlot;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Plot> for String {
    fn from(value: Plot) -> Self {
        value.name()
    }
}

/// Mirrors Autumn 0.11's FNV-1a string routing modulo 16,384.
#[must_use]
pub fn routing_slot(tenant: &str) -> u16 {
    let hash = tenant
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    // Only the bottom 14 bits are used by Autumn's routing.
    #[allow(clippy::cast_possible_truncation)]
    let slot = (hash & 0x3fff) as u16;
    slot
}

/// Encodes a tenant scope followed by an arbitrary application key.
#[must_use]
pub fn scoped_key(tenant: &str, key: &[u8]) -> Vec<u8> {
    [tenant.as_bytes(), &[0xff], key].concat()
}

/// Removes the exact tenant scope if it prefixes the key.
#[must_use]
pub fn unscoped<'a>(tenant: &str, key: &'a [u8]) -> Option<&'a [u8]> {
    key.strip_prefix(tenant.as_bytes())?.strip_prefix(&[0xff])
}
