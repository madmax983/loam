//! Proof model for the set of newly stored content hashes.
use vstd::prelude::*;

verus! {
proof fn stored_hashes_are_new(previous: Set<int>, current: Set<int>, hash: int)
    ensures current.difference(previous).contains(hash) ==>
        current.contains(hash) && !previous.contains(hash),
{
}
}
