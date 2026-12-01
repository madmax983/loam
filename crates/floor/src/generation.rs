//! Accounting over the actual manifest format emitted by Autumn 0.11.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// A committed generation's file reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Original relative path inside the `RocksDB` checkpoint.
    pub path: String,
    /// SHA-256 of the checkpoint file.
    pub sha256: String,
    /// Generation storing the content-addressed blob.
    pub holder: String,
    /// Length of the checkpoint file in bytes.
    pub len: u64,
}

/// Accounting fields read from Autumn's generation commit marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Generation {
    /// Generation identifier.
    pub generation: String,
    /// Fencing epoch, when ownership is enabled.
    pub epoch: Option<u64>,
    /// Snapshot creation time in Unix milliseconds.
    pub created_ms: i64,
    /// References to all checkpoint files.
    pub files: Vec<FileRecord>,
}

/// Counts and bytes are measured per distinct content hash.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationStats {
    /// Content blobs written in this generation.
    pub new_files: usize,
    /// Content blobs referenced from an earlier holder.
    pub reused_files: usize,
    /// Content bytes written in this generation.
    pub shipped_bytes: u64,
    /// Bytes rewritten even though the previous manifest contains the SST hash.
    pub reshipped_sst_bytes: u64,
}

impl Generation {
    /// Compares generations using Autumn's epoch-first restore order.
    #[must_use]
    pub fn order(&self) -> (u64, i64, &str) {
        (
            self.epoch.unwrap_or_default(),
            self.created_ms,
            &self.generation,
        )
    }

    /// Counts physical content writes from the holder fields.
    #[must_use]
    pub fn measure(&self, previous: Option<&Self>) -> GenerationStats {
        let earlier: HashSet<_> = previous
            .into_iter()
            .flat_map(|g| &g.files)
            .map(|f| &f.sha256)
            .collect();
        let mut seen = HashSet::new();
        let mut stats = GenerationStats::default();
        for f in &self.files {
            if !seen.insert(&f.sha256) {
                continue;
            }
            if f.holder == self.generation {
                stats.new_files += 1;
                stats.shipped_bytes += f.len;
                if Path::new(&f.path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sst"))
                    && earlier.contains(&f.sha256)
                {
                    stats.reshipped_sst_bytes += f.len;
                }
            } else {
                stats.reused_files += 1;
            }
        }
        stats
    }
}
