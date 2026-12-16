#![allow(dead_code)]

use std::collections::HashMap;
use std::rc::Rc;

use rchat_p2p_acl::facts::empty_result;
use rchat_p2p_acl::js::{self, Content, Id};
use rchat_p2p_acl::limits::{AGREED, Agreed};
use rchat_p2p_acl::rules::{AclEv, Cls, Ctx, Rank, Rec, bot};
use serde_json::Value;

/// The xorshift generator the client's tests draw from.
pub struct Rng(pub u32);

impl Rng {
    pub fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        f64::from(x) / 4_294_967_296.0
    }
    pub fn int(&mut self, n: usize) -> usize {
        (self.next() * n as f64).floor() as usize
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.next() < p
    }
}

pub fn content(v: Value) -> Content {
    v.as_object().expect("an object").clone()
}

pub fn ev(id: &str, t: &str, a: &str, dev: &str, seq: i64, ap: &[&str], c: Value) -> AclEv {
    AclEv {
        id: js::id(id),
        t: js::id(t),
        a: js::id(a),
        relay: None,
        dev: js::id(dev),
        seq,
        ap: ap.iter().map(|p| js::id(p)).collect(),
        aprev: None,
        iprev: None,
        ts: 0,
        c: Rc::new(content(c)),
        ikh: None,
    }
}

pub fn rec(k: Rank, cls: Cls) -> Rec {
    Rec {
        k,
        cls,
        self_d: false,
        exempt: false,
        depth: -1,
        epoch: js::blank(),
        local: empty_result().into(),
        pool: None,
    }
}

pub fn plain() -> Rec {
    rec(bot(), Cls::G)
}

/// A replica's events and records, by id.
#[derive(Default)]
pub struct Store {
    pub evs: HashMap<Id, Rc<AclEv>>,
    pub recs: HashMap<Id, Rc<Rec>>,
    pub order: Vec<Id>,
}

impl Store {
    pub fn put(&mut self, e: AclEv, r: Rec) {
        self.order.push(e.id.clone());
        self.recs.insert(e.id.clone(), Rc::new(r));
        self.evs.insert(e.id.clone(), Rc::new(e));
    }
}

impl Ctx for Store {
    fn ev(&self, id: &str) -> Rc<AclEv> {
        self.evs[id].clone()
    }
    fn rec(&self, id: &str) -> Rc<Rec> {
        self.recs[id].clone()
    }
    fn lim(&self) -> &Agreed {
        &AGREED
    }
}
