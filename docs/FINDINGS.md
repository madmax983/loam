# Loam findings

Tested against Autumn 0.11.0 and `autumn-plugin-rocksdb` 0.5.0 on Apple Silicon.

## For the plugin README

- A self-managed RocksDB fleet on Autumn 0.11 needs explicit generation replication. The shared SQLite control database can back both ownership and tombstones. The v12 boot-time installer already addresses this finding, so no duplicate issue was filed. [Autumn PR #3807](https://github.com/autumn-foundation/autumn/pull/3807)
- The standalone plugin exported its RocksDB metric families. A fleet host returned HTTP 200 from Prometheus with zero `rocksdb_*` lines after successful batch writes. Use `DatabaseFleet::stats()` for aggregate residency and open counts today, and `with_db` for individual tenant-mode column-family properties. [RocksDB issue #10](https://github.com/autumn-foundation/autumn-plugin-rocksdb/issues/10)
- The slot scope rejects raw access with `RocksDbError::NotSupported`. In 0.5.0, calling `or_http()` surfaced that expected refusal as HTTP 500 for `with_db`. Loam’s soil handler returns 400. [RocksDB issue #11](https://github.com/autumn-foundation/autumn-plugin-rocksdb/issues/11)
- The content-addressed replica already carries the file holder and byte length. For each generation, count each hash held by that generation once. The manifest paths include the RocksDB checkpoint directory, where `CURRENT` identifies the entry point for an independent read-only reader.

## Verification runs

| Trial | Observed result |
| --- | --- |
| Ten crashes at the default five-second cadence | Each restored the three shipped leaves and lost exactly the two writes made after the committed generation. Each lost leaf had a name and a write time within five seconds of the kill. |
| Clean drain and failback | Every acknowledged leaf was present after failback to an empty primary volume. |
| Destination killed during drift | The source still held the leaf. A second drift landed after the destination checkpoint contained the expected revision. |
| Frozen primary after takeover | The probe of the old host returned HTTP 421. The serve log recorded zero overlapping plot epochs. |
| Incremental ships | Existing SST data was reused. The manifest audit counted zero unchanged SST bytes shipped twice. |
| Delete and manual compaction | The live scan emptied while the existing SSTs retained their bytes. Compaction then reduced live litter SST bytes. |
| Slot scopes | Two live tenants shared a slot, paged independently and remained isolated after one tenant was cleared. The pure codec passed 10,000 generated cases. |
| Notebook | The audit cache stayed fixed until its TTL expired. The downloaded checkpoint contained `CURRENT`. An open read-only naturalist kept the same report through subsequent writes. |

## Pressure and latency

The first all-plots-at-once Gust peaked at 22,780,568 resident bytes on one host, 35.8% above the 16,777,216-byte budget. It reported 18 write retries, zero HTTP 504s and zero closes during the sample. A sampled resident budget is an eviction threshold, and busy work can continue past it.

The four-cohort Gust produced 122,112 drops across the measured run. Its maximum sampled resident bytes on either host was 15,365,136. The run recorded 39 retries and zero HTTP 504s or database closes in the measured window. The routed HTTP status and the plugin’s own call-timeout metric are different signals. The fleet exporter gap prevents matching them directly in 0.5.0.

The release run’s quiet conductor p95 was 344 ms across 24 samples. The full quiet-plus-Gust window reached 371 ms across 36 samples. This misses the 100 ms target. A separate trace showed recurring host write and journal latency while generations were shipping. Loam coalesces normal leaf fall, hue rewrites and rot by plot, and reads proof checkpoints outside the tick’s write path.

An isolated idle plot closed 11.87 seconds after it first appeared open, consistent with the configured 12-second idle threshold. A paired quiet run measured 271 ms p95 with synchronous notebook writes and 255 ms without them, each across 24 samples. Both missed the target. Loam keeps synchronous notebook writes for the operation journal.
