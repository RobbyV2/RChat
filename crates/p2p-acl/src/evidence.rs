//! Device evidence among indexed events: events of one device with one seq, or with one aprev.
//! Found as events are indexed, so an evaluation reads only the groups of two or more, and a
//! device that never forked has none. An admitted event's aprev is its device's latest event in
//! its past, so an event above its device's highest seq whose aprev is the device's latest
//! indexed event shares neither with an earlier one; from a device's first other event on, its
//! events are looked up by seq and by aprev.

use std::collections::HashMap;

use crate::js::Id;
use crate::reach::Map;
use crate::rules::AclEv;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceGroup {
    pub dev: Id,
    /// Indexed events sharing the key, in index order.
    pub ix: Vec<usize>,
}

#[derive(Clone, Copy)]
enum Slot {
    One(usize),
    Group(usize),
}

#[derive(Default)]
struct Keyed {
    seq: HashMap<i64, Slot>,
    prev: HashMap<Id, Slot>,
}

#[derive(Default)]
pub struct Evidence {
    pub groups: Vec<EvidenceGroup>,
    top: Map<Id, (i64, usize)>,
    keyed: Map<Id, Keyed>,
}

fn aprev(e: &AclEv) -> Id {
    e.aprev.clone().unwrap_or_else(crate::js::blank)
}

impl Evidence {
    /// Event `i`, after `own` (its device's indexed events, `i` among them) took it.
    pub fn add(
        &mut self,
        i: usize,
        e: &AclEv,
        own: &[usize],
        evs: &[std::rc::Rc<AclEv>],
        ids: &[Id],
    ) {
        let Some(t) = self.top.get_mut(&e.dev) else {
            self.top.insert(e.dev.clone(), (e.seq, i));
            return;
        };
        let clean = e.seq > t.0 && *aprev(e) == *ids[t.1];
        t.0 = t.0.max(e.seq);
        t.1 = i;
        if !self.keyed.contains_key(&e.dev) {
            if clean {
                return;
            }
            let mut k = Keyed::default();
            for &j in own {
                if j == i {
                    continue;
                }
                k.seq.insert(evs[j].seq, Slot::One(j));
                k.prev.insert(aprev(&evs[j]), Slot::One(j));
            }
            self.keyed.insert(e.dev.clone(), k);
        }
        let k = self.keyed.get_mut(&e.dev).expect("keyed above");
        put(&mut self.groups, k.seq.entry(e.seq), &e.dev, i);
        put(&mut self.groups, k.prev.entry(aprev(e)), &e.dev, i);
    }
}

fn put<K>(
    groups: &mut Vec<EvidenceGroup>,
    slot: std::collections::hash_map::Entry<'_, K, Slot>,
    dev: &Id,
    i: usize,
) {
    use std::collections::hash_map::Entry;
    match slot {
        Entry::Vacant(v) => {
            v.insert(Slot::One(i));
        }
        Entry::Occupied(mut o) => match *o.get() {
            Slot::One(s) => {
                groups.push(EvidenceGroup {
                    dev: dev.clone(),
                    ix: vec![s, i],
                });
                o.insert(Slot::Group(groups.len() - 1));
            }
            Slot::Group(g) => groups[g].ix.push(i),
        },
    }
}
