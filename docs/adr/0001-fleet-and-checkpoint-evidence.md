# ADR 0001 · Fleet layout and drift evidence

- **Status** Accepted
- **Date** 2026-12-01
- **Decider** Loam maintainers

## Decision

Run the console and each fleet host as separate processes. Host A and Host B own disjoint halves of Autumn’s slot range. Host C starts on an empty volume and claims A’s half. A clean failback drains C and archives A’s old volume. The shared SQLite database holds Autumn’s ownership leases and replica tombstones. The replica is an independent local directory.

Tenant mode uses the canonical plot name. Each plot gets its own RocksDB volume and can expose live soil. Autumn 0.11 hashes the entire routing string across 16,384 slots, so the unmodified names rarely share slots. In slot mode Loam derives distinct tenant aliases that land in eight chosen slots. Each plot keeps its canonical display identity and its original ownership half.

Record a write intent in the notebook before the conductor contacts a host. Batches use stable leaf keys and can be retried. A cross-plot batch writes the destination leaf and a revision receipt together. The console reads both from the newest committed generation’s checkpoint. Only after that match does a separate batch delete the old copy.

## Consequences

Drift takes at least as long as the next usable generation. Reading the actual checkpoint handles clock overlap and avoids treating a ship timestamp as evidence that a particular write was copied. The notebook tracks the logical leaf once even if the storage temporarily holds two copies. A paused floor finishes existing flights and retries.

Loam attaches the local generation lifecycle explicitly on 0.11. Autumn’s engine-neutral boot-time installer landed for the next release, so that wiring has an upstream replacement once the plugin adopts it. [Autumn PR #3807](https://github.com/autumn-foundation/autumn/pull/3807)
