//! Proof model for exclusive fates and the source-delete rule.
use vstd::prelude::*;

verus! {
enum Fate { Pending, Settled, Airborne, Composted, Rewound, Ghost, Lost }
enum Event { Inserted, Departed, Landed, Rotted, Restored }

spec fn one_fate(f: Fate) -> int {
    (if f is Pending { 1int } else { 0int })
    + (if f is Settled { 1int } else { 0int })
    + (if f is Airborne { 1int } else { 0int })
    + (if f is Composted { 1int } else { 0int })
    + (if f is Rewound { 1int } else { 0int })
    + (if f is Ghost { 1int } else { 0int })
    + (if f is Lost { 1int } else { 0int })
}

spec fn transition(before: Fate, after: Fate, event: Event, replicated: bool) -> bool {
    match event {
        Event::Inserted => before is Pending && after is Settled,
        Event::Departed => before is Settled && after is Airborne,
        Event::Landed => replicated && before is Airborne && after is Settled,
        Event::Rotted => (before is Settled || before is Rewound || before is Ghost) && after is Composted,
        Event::Restored => !(before is Lost)
            && (after is Settled || after is Rewound || after is Ghost || after is Lost),
    }
}

spec fn assigned(fates: Seq<Fate>) -> int
    decreases fates.len(),
{
    if fates.len() == 0 { 0 } else { one_fate(fates.last()) + assigned(fates.drop_last()) }
}

proof fn enum_cases_count_once(fate: Fate)
    ensures one_fate(fate) == 1,
{
    match fate { Fate::Pending => (), Fate::Settled => (), Fate::Airborne => (),
        Fate::Composted => (), Fate::Rewound => (), Fate::Ghost => (), Fate::Lost => () }
}

proof fn the_census_counts_every_drop_once(fates: Seq<Fate>)
    ensures assigned(fates) == fates.len(),
    decreases fates.len(),
{
    if fates.len() > 0 {
        enum_cases_count_once(fates.last());
        the_census_counts_every_drop_once(fates.drop_last());
    }
}

proof fn no_acknowledged_event_revives_a_loss(before: Fate, after: Fate, event: Event, replica: bool)
    requires transition(before, after, event, replica)
    ensures !(before is Lost), event is Landed ==> replica,
{
    match event { Event::Inserted => (), Event::Departed => (), Event::Landed => (),
        Event::Rotted => (), Event::Restored => () }
}
}
