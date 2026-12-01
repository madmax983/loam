//! Contracts for routing, census, generation reuse and slot scopes.
use floor::{
    Fate, FileRecord, Generation, Leaf, LeafId, Plot, Record, census, scoped_key, unscoped,
};
use proptest::prelude::*;

#[test]
fn drift_requires_a_matching_replica_before_source_deletion() {
    let from = Plot::new(0, 0).unwrap();
    let to = from.east();
    assert_eq!(to.column(), 1);
    let leaf = Leaf::new(LeafId(42), 12);
    let mut r = Record::pending(from, leaf);
    r.settle().unwrap();
    r.depart(to).unwrap();
    assert!(r.land().is_err());
    assert!(r.witness(to, 13, "new").is_err());
    assert!(r.witness(from, 12, "new").is_err());
    r.witness(to, 12, "new").unwrap();
    r.land().unwrap();
    assert_eq!(r.plot, to);
    assert_eq!(r.fate, Fate::Settled);
    assert_eq!(census([&r]).total(), 1);
    r.restore(Fate::Lost).unwrap();
    assert!(r.restore(Fate::Settled).is_err());
}

#[test]
fn the_floor_uses_eight_shared_slots_with_multiple_tenants() {
    use std::collections::{BTreeMap, BTreeSet};
    let mut shared = BTreeMap::<_, BTreeSet<_>>::new();
    for plot in Plot::all() {
        assert_eq!(plot.name().parse(), Ok(plot));
        let tenant = plot.slot_tenant();
        assert_eq!(plot.west().east(), plot);
        assert_eq!(plot.tenant_slot(), floor::routing_slot(&plot.name()));
        assert_eq!(floor::routing_slot(&tenant), plot.meadow_slot());
        assert_eq!(
            floor::routing_slot(&tenant) < 8192,
            plot.tenant_slot() < 8192
        );
        shared.entry(plot.meadow_slot()).or_default().insert(tenant);
    }
    assert_eq!(shared.len(), 8);
    assert_eq!(shared.values().map(BTreeSet::len).sum::<usize>(), 96);
    assert!(shared.values().all(|plots| plots.len() > 1));
    assert!("plot-12-0".parse::<Plot>().is_err());
    assert!("plot-0-08".parse::<Plot>().is_err());
}

#[test]
fn manifest_counts_each_stored_hash_once_and_detects_reuploads() {
    let known = |holder: &str| FileRecord {
        path: "000002.sst".into(),
        sha256: "a".into(),
        holder: holder.into(),
        len: 12,
    };
    let new = FileRecord {
        path: "MANIFEST".into(),
        sha256: "b".into(),
        holder: "g2".into(),
        len: 4,
    };
    let first = Generation {
        generation: "g1".into(),
        epoch: Some(1),
        created_ms: 9,
        files: vec![known("g1")],
    };
    let mut second = Generation {
        generation: "g2".into(),
        epoch: Some(2),
        created_ms: 8,
        files: vec![known("g1"), new.clone(), new],
    };
    assert!(second.order() > first.order());
    let stats = second.measure(Some(&first));
    assert_eq!(
        (
            stats.new_files,
            stats.reused_files,
            stats.shipped_bytes,
            stats.reshipped_sst_bytes
        ),
        (1, 1, 4, 0)
    );
    second.files[0] = known("g2");
    assert_eq!(second.measure(Some(&first)).reshipped_sst_bytes, 12);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10_000))]
    #[test]
    fn a_slot_prefix_cannot_leak_to_another_tenant(a in ".{0,24}", suffix in ".{1,8}", key in prop::collection::vec(any::<u8>(), 0..48)) {
        let b = format!("{a}{suffix}");
        let akey = scoped_key(&a, &key);
        let bkey = scoped_key(&b, &key);
        prop_assert_eq!(unscoped(&a, &akey), Some(key.as_slice()));
        prop_assert_eq!(unscoped(&b, &bkey), Some(key.as_slice()));
        prop_assert_eq!(unscoped(&b, &akey), None);
        prop_assert_eq!(unscoped(&a, &bkey), None);
    }

    #[test]
    fn arbitrary_transition_sequences_conserve_allocations(actions in prop::collection::vec(0..9u8, 0..200)) {
        let one = Plot::new(0, 0).unwrap();
        let two = one.east();
        let mut record = Record::pending(one, Leaf::new(LeafId(1), 10));
        for action in actions {
            let before = record.fate.clone();
            let result = match action {
                0 => record.settle(),
                1 => record.depart(if record.plot == one { two } else { one }),
                2 => record.witness(two, 10, "generation"),
                3 => record.land(),
                4 => record.compost(),
                5 => record.restore(Fate::Rewound),
                6 => record.restore(Fate::Ghost),
                7 => record.restore(Fate::Lost),
                _ => record.restore(Fate::Settled),
            };
            prop_assert_eq!(census([&record]).total(), 1);
            if before == Fate::Lost || result.is_err() {
                prop_assert_eq!(&record.fate, &before);
            }
        }
    }
}

#[test]
fn leaf_keys_preserve_global_chronology_through_revisions() {
    use floor::{Mode, Species};
    let leaf = Leaf::new(LeafId(0), 2);
    let aged = leaf.reddened(10);
    assert_eq!(leaf.species, Species::Birch);
    assert_eq!(
        [
            Species::Birch.lifetime(),
            Species::Maple.lifetime(),
            Species::Oak.lifetime()
        ],
        [160, 240, 320]
    );
    assert_eq!(aged.hue + 1, leaf.hue);
    assert_eq!(aged.revision, 10);
    assert_eq!(aged.key(), leaf.key());
    assert!(leaf.key() < Leaf::new(LeafId(1), 3).key());
    assert_eq!(leaf.reddened(u64::MAX).hue, 0);
    assert_eq!(Mode::default().as_str(), "tenant");
    assert_eq!(Mode::Slot.as_str(), "slot");
}
