# Loam invariants

A plot is one of 96 coordinates in a 12 × 8 grid. Its logical identity stays fixed across modes. In slot mode a deterministic tenant suffix packs plots into eight Autumn slots. The full tenant id still identifies the scope.

| Claim | Contract | Check |
| --- | --- | --- |
| C1 | A drop gets a unique id and exactly one fate. A retry uses the same id. The census is a partition of the allocations. | Verus, floor properties, console drill |
| C2 | Drift writes the destination before touching the source. Source deletion requires a committed replica whose RocksDB checkpoint contains the destination leaf at the expected revision. A retry is idempotent and a lost leaf is terminal. | Verus, destination checkpoint reader, killed-host test |
| C3 | A generation stores each newly shipped hash once and refers to the prior holder for any hash in the preceding generation. Count physical stored bytes once per hash. | Verus, hash-ledger tests, real manifest audit |
| C4 | Only the current range holder and epoch may serve. Restoration picks the highest epoch and latest timestamp in that epoch. | Verus, three-process lease test |
| C5 | A UTF-8 tenant followed by byte FF forms a prefix that no different tenant scope can match. | Verus, property and slot-host tests |
| C6 | A restored-away leaf must have a last write newer than the committed recovery point for its plot. | Three-process kill test and console write/restore audit |
| C7 | A key disappears immediately from reads. Disk reclamation follows compaction with no pinned reader. | Real RocksDB test |
| C8 | Record peak resident memory and its configured budget during the Gust. The budget is an eviction threshold. | Console metrics and drill |

An allocated leaf starts as pending. A write acknowledgement settles it. A destination acknowledgement changes a settled leaf to airborne. A separate evidence step authorizes deletion at the source. Acknowledged source deletion settles the leaf at the destination. An acknowledged rot delete marks it composted. Restore compares the actual stored version and routes it to settled, airborne, rewound, ghost or lost as applicable. Lost stays terminal.

The proof scoreboard applies to these models. Rust tests relate the models to runtime data. The plugin, SQLite ownership store and RocksDB checkpoint implementation form the trusted storage boundary.
