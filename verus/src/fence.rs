//! Proof model for epochs and deterministic restore ordering.
use vstd::prelude::*;

verus! {
spec fn serves(host: int, epoch: nat, owner: int, current: nat) -> bool {
    host == owner && epoch == current
}

spec fn newer(e: nat, time: int, other_e: nat, other_time: int) -> bool {
    e > other_e || (e == other_e && time > other_time)
}

proof fn unique_owner(a: int, b: int, owner: int, e: nat, current: nat)
    requires serves(a, e, owner, current), serves(b, e, owner, current)
    ensures a == b,
{
}

proof fn fences_increase_and_take_priority(before: nat, after: nat, t: int, u: int)
    requires after > before
    ensures newer(after, t, before, u), !newer(before, u, after, t),
{
}
}
