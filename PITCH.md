# Loam

Loam turns a RocksDB LSM tree into a forest floor. Leaves land in memory, settle into SST layers, and disappear from reads when they rot. Compaction eventually reclaims the space. The observer can see how much an incremental generation ships and how the shared write buffer changes the shape of the floor.

Host A and Host B serve 96 plots. Host C takes over A’s range on an empty volume. Fly starts leaf fall, Gust increases write pressure, and the fleet controls exercise a clean stop, a crash, and an expired lease. A cross-plot leaf stays airborne until Loam opens a committed destination checkpoint containing its exact revision.

Tenant mode gives every plot its own database and soil profile. Slot mode puts the same plots into eight shared databases and gives the observer a scoped Rake and Clear. A separate RocksDB notebook records the census, generations, and events. It serves paged scans, sessions, an expiring audit cache, and checkpoint downloads.

The experiment is meant to yield upstream findings. [See the measurement and issue log](docs/FINDINGS.md).
