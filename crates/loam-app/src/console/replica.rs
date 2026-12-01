//! Reads commit markers and pins destination snapshots for flight evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use autumn_plugin_rocksdb::{Database, rocksdb::Options};
use floor::{Generation, GenerationStats, Leaf, scoped_key};
use serde::{Deserialize, Serialize};

pub(super) type Manifests = BTreeMap<String, Vec<Generation>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct LedgerRow {
    pub(super) key: String,
    pub(super) manifest: Generation,
    pub(super) totals: GenerationStats,
}

pub(super) async fn scan(root: PathBuf) -> Result<Manifests> {
    tokio::task::spawn_blocking(move || scan_sync(&root)).await?
}

fn scan_sync(root: &Path) -> Result<Manifests> {
    let mut databases = BTreeMap::<String, Vec<Generation>>::new();
    for entry in walkdir::WalkDir::new(root).max_depth(6) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error)
                if error
                    .io_error()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if entry.file_name() != "manifest.json" {
            continue;
        }
        let relative = entry.path().strip_prefix(root)?;
        let parts = relative.iter().collect::<Vec<_>>();
        if let [directory, kind, key, generations, id, _] = parts.as_slice()
            && *directory == "fleet"
            && *generations == "generations"
        {
            let bytes = match fs::read(entry.path()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let generation: Generation = serde_json::from_slice(&bytes)
                .with_context(|| format!("invalid replica manifest at {}", relative.display()))?;
            ensure!(
                *id == generation.generation.as_str(),
                "replica manifest id and directory disagree"
            );
            let key = format!("{}:{}", kind.to_string_lossy(), key.to_string_lossy());
            databases.entry(key).or_default().push(generation);
        }
    }
    for manifests in databases.values_mut() {
        manifests.sort_unstable_by(|a, b| a.order().cmp(&b.order()));
    }
    Ok(databases)
}

pub(super) fn ledger(manifests: &Manifests) -> Vec<LedgerRow> {
    manifests
        .iter()
        .flat_map(|(key, versions)| {
            versions
                .iter()
                .enumerate()
                .map(move |(i, manifest)| LedgerRow {
                    key: key.clone(),
                    totals: manifest.measure(i.checked_sub(1).map(|previous| &versions[previous])),
                    manifest: manifest.clone(),
                })
        })
        .collect()
}

pub(super) async fn witnessed(
    root: PathBuf,
    key: String,
    generation: Generation,
    checks: Vec<(Option<String>, Leaf)>,
) -> Result<BTreeSet<floor::LeafId>> {
    tokio::task::spawn_blocking(move || {
        let (kind, database) = key.split_once(':').context("invalid fleet key")?;
        let source = root
            .join("fleet")
            .join(kind)
            .join(database)
            .join("generations");
        let scratch = tempfile::tempdir_in(&root)?;
        for file in &generation.files {
            ensure!(
                !file.path.contains('\\')
                    && file
                        .path
                        .split('/')
                        .all(|part| !matches!(part, "" | "." | "..")),
                "invalid replica file path"
            );
            ensure!(
                file.holder
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
                "invalid generation holder"
            );
            ensure!(
                file.sha256.len() == 64 && file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "invalid content hash"
            );
            let blob = source.join(&file.holder).join("files").join(&file.sha256);
            let target = scratch.path().join(&file.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            // The link pins immutable content if a later generation prunes its holder.
            fs::hard_link(blob, &target)?;
            ensure!(
                target.metadata()?.len() == file.len,
                "replica blob length disagrees with its manifest"
            );
        }
        let current = generation
            .files
            .iter()
            .find(|file| {
                Path::new(&file.path)
                    .file_name()
                    .is_some_and(|name| name == "CURRENT")
            })
            .context("destination checkpoint has no CURRENT file")?;
        let database = scratch.path().join(&current.path);
        let database = database
            .parent()
            .context("destination checkpoint has no directory")?;
        let db = Database::open_cf_for_read_only(
            &Options::default(),
            database,
            ["litter", "drift", "autumn_fleet"],
            false,
        )?;
        let litter = db
            .cf_handle("litter")
            .context("destination checkpoint has no litter family")?;
        let drift = db
            .cf_handle("drift")
            .context("destination checkpoint has no drift family")?;
        let mut result = BTreeSet::new();
        for (tenant, leaf) in checks {
            let plain = leaf.key();
            let key = tenant.as_ref().map_or_else(
                || plain.as_bytes().to_vec(),
                |name| scoped_key(name, plain.as_bytes()),
            );
            if db.get_cf(drift, &key)?.as_deref() == Some(leaf.revision.to_be_bytes().as_slice())
                && db
                    .get_cf(litter, &key)?
                    .is_some_and(|raw| serde_json::from_slice::<Leaf>(&raw).ok() == Some(leaf))
            {
                result.insert(leaf.id);
            }
        }
        Ok(result)
    })
    .await?
}
