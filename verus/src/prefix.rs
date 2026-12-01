//! Proof model for the UTF-8 delimiter boundary.
use vstd::prelude::*;

verus! {
spec fn valid(t: Seq<u8>) -> bool {
    forall |i: int| 0 <= i < t.len() ==> t[i] != 255
}

spec fn matches(t: Seq<u8>, key: Seq<u8>) -> bool {
    &&& t.len() < key.len()
    &&& key[t.len() as int] == 255
    &&& forall |i: int| 0 <= i < t.len() ==> key[i] == t[i]
}

proof fn scoped_key_has_one_tenant(a: Seq<u8>, b: Seq<u8>, key: Seq<u8>)
    requires valid(a), valid(b), matches(a, key), matches(b, key)
    ensures a == b,
{
    if a.len() < b.len() {
        assert(key[a.len() as int] == b[a.len() as int]);
        assert(b[a.len() as int] != 255);
    } else if b.len() < a.len() {
        assert(key[b.len() as int] == a[b.len() as int]);
        assert(a[b.len() as int] != 255);
    } else {
        assert(a =~= b);
    }
}
}
