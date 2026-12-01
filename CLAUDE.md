# Working on Loam

Loam is a loopback experiment. Preserve the released adapter boundary of Autumn 0.11 and RocksDB plugin 0.5 until the dependency pairing changes.

- `crates/floor` owns pure types, foliage, scope encoding and manifest math. Prove the critical contracts in `verus/src`. Test the pure Rust interfaces through `crates/floor/tests`.
- `crates/loam-app/src/host.rs` starts the fleet, attaches generation replication and exposes the host wire protocol. The host uses one volume and shares only the control and replica paths.
- `crates/loam-app/src/console` owns the processes, observer, notebook, and journal. Keep HTTP calls at the host process boundary. Save pending leaf changes before writes and record acknowledgements afterward. A landing requires destination evidence from the committed checkpoint.
- The browser shell lives in `crates/loam-app/src/console/views.rs`. Keep browser assets under `crates/loam-app/static` and link to them with Autumn’s `asset_url`.
- `crates/loam-app/tests/floor.rs` exercises real host processes. `tools/drill.py` drives the release console. `docs/SPEC.md` maps each property to its checks. Record measured behavior and upstream links in `docs/FINDINGS.md`.

Run `./verify.sh --quick` before a commit and the full `./verify.sh` before submitting a PR. Loopback sockets, child processes, and Clang are needed. `LOAM_LAB_DIR` and `LOAM_HOST_BASE_PORT` isolate a parallel run. Activate the local hook with `git config core.hooksPath .githooks`.
