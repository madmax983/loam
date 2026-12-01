//! Pure routing, leaf lifecycle and replica accounting for a Loam floor.

mod generation;
mod leaf;
mod plot;

pub use generation::{FileRecord, Generation, GenerationStats};
pub use leaf::{Census, Fate, Leaf, LeafId, Record, Species, TransitionError, census};
pub use plot::{HEIGHT, InvalidPlot, Mode, Plot, WIDTH, routing_slot, scoped_key, unscoped};
