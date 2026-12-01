# Loam

Loam is a 96-plot forest floor running on Autumn 0.11 and its RocksDB fleet plugin 0.5. The observer shows how RocksDB stores, replicates and restores the leaves.

```sh
ulimit -n 4096
cargo run --release
```

Open [the observatory](http://127.0.0.1:3000). The first build compiles RocksDB with Clang. On macOS install the Xcode command-line tools. On Linux install Clang and libclang development libraries.

![Tenant-mode floor with airborne leaves, soil layers and generation bytes](docs/shots/tenant-floor.png)

## Follow a leaf

1. **Fly** starts leaf fall. Plot colors follow the leaves and their age. Airborne leaves have a destination write and are waiting for evidence from a shipped checkpoint.
2. **Select a plot** to see live memtables, SSTs grouped by level, estimated ghost bytes when tombstones are present, and up to eight recorded generations. **Compact soil** flushes and compacts its user column families.
3. **Gust** sends load through eight workers for 30 seconds. Watch the open count, resident bytes, eviction, and write retry counters.
4. **Stop, Kill, or Freeze Host A.** Host C opens the range on an empty volume. **Thaw and probe** checks for HTTP 421 after takeover. **Fail back** drains Host C and restores A on a fresh volume. The census names the leaves lost during recovery and records their last write and generation times.
5. Start a **Slot** run. **Rake** pages through one plot’s keys, and **Clear plot** calls the plugin’s scoped deletion. The inspector shows the shared database and its manifests. Earlier runs stay on disk. [See the slot-mode inspector](docs/shots/slot-floor.png).

The **Field notebook** shows paged census records, a two-second replica audit cache, saved view settings, and a downloadable RocksDB checkpoint. Run `cargo run --release -- naturalist` and open [the read-only report](http://127.0.0.1:3001). Its as-of stamp and report stay fixed until the process reopens the notebook.

## Processes and data

```mermaid
flowchart LR
    UI["Observer and SSE"] --> Console["Loam console"]
    Console --> Notebook["Standalone RocksDB notebook"]
    Console -->|HTTP| A["Host A"]
    Console -->|HTTP| B["Host B"]
    Console -->|HTTP| C["Host C standby"]
    A & B & C --> Ownership["Shared SQLite leases and tombstones"]
    A & B & C --> Replica["Generation manifests and blobs"]
    Replica -->|Checkpoint evidence| Console
    Notebook --> Reader["Read-only naturalist"]
```

The console starts two primary processes and starts the standby on a takeover. It writes a host config into each volume and binds all listeners to loopback. The default lab directory is `loam-lab`. Set `LOAM_LAB_DIR` to use another directory, `LOAM_HOST_BASE_PORT` to move the host ports, and `LOAM_NATURALIST_PORT` to move the reader. Use Autumn’s `AUTUMN_SERVER__PORT` for the console.

## Verification

Install `cargo-llvm-cov`, Autumn CLI 0.11.0, Python 3, and [Verus](https://github.com/verus-lang/verus/releases/tag/release%2F0.2026.08.23.fbbbbcf). Run `./verify.sh` for formatting, Clippy, workspace tests, floor coverage, a release console drill, the Autumn route audit, and Verus. `./verify.sh --quick` runs through coverage. The drill uses its own directory and loopback ports. Set `LOAM_KEEP_VERIFY_DATA=1` to inspect the console log and test volumes afterward.

- [Claims and verification boundary](docs/SPEC.md)
- [Measurements and upstream findings](docs/FINDINGS.md)
- [Storage and drift decisions](docs/adr/0001-fleet-and-checkpoint-evidence.md)
