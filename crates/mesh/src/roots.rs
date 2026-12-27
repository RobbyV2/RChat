//! A single hosted scope. Record exactly which devices were handed day roots.
//! A device can unpair and still hold those roots when its owner leaves.

use crate::SUITE;
use crate::keys::{DeviceKey, Reader, Route, Scope};
use rchat_crypto::{Error, aead, random};
use std::collections::{BTreeMap, HashMap, HashSet};
use zeroize::Zeroizing;

pub const REDRAWS_MAX: usize = 8;
pub type Pairing = [u8; 16];

pub struct Paired {
    pub(crate) account: u64,
    pub(crate) device: u64,
    pub(crate) pairing: Pairing,
    pub(crate) key: DeviceKey,
    pub(crate) send: bool,
}

pub struct Root {
    pub row: u64,
    pub day: u32,
    bytes: Zeroizing<[u8; 32]>,
}

pub struct Wrapped {
    pub row: u64,
    pub day: u32,
    pub wire: Vec<u8>,
}

fn wrap_key(
    device: &DeviceKey,
    scope: &Scope,
    pairing: &Pairing,
    day: u32,
    row: u64,
) -> Zeroizing<[u8; 32]> {
    device.derive(
        "rchat mesh root wrap v1",
        &[
            scope.bytes(),
            pairing,
            &day.to_be_bytes(),
            &row.to_be_bytes(),
        ],
    )
}

const WRAP: aead::Aead = aead::Aead::XChaCha20Poly1305;

impl Wrapped {
    pub fn open(&self, device: &DeviceKey, scope: &Scope, pairing: &Pairing) -> Option<Root> {
        if self.wire.len() != 1 + 24 + 32 + aead::TAG_LEN || self.wire[0] != SUITE as u8 {
            return None;
        }
        let key = wrap_key(device, scope, pairing, self.day, self.row);
        let (aad, sealed) = self.wire.split_at(25);
        let plain = Zeroizing::new(aead::open(WRAP, &key, &aad[1..], aad, sealed).ok()?);
        Some(Root {
            day: self.day,
            row: self.row,
            bytes: Zeroizing::new(plain.as_slice().try_into().ok()?),
        })
    }
}

/// Seal one persisted root with the same binding as an in-memory roster.
/// The caller has already checked the device's current scope membership.
pub fn wrap_stored(
    device: &DeviceKey,
    scope: &Scope,
    pairing: &Pairing,
    day: u32,
    row: u64,
    root: &[u8; 32],
) -> Result<Wrapped, Error> {
    let key = wrap_key(device, scope, pairing, day, row);
    let nonce = random::array::<24>()?;
    let mut wire = vec![SUITE as u8];
    wire.extend_from_slice(&nonce);
    let sealed = aead::seal(WRAP, &key, &nonce, &wire, root)?;
    wire.extend_from_slice(&sealed);
    Ok(Wrapped { row, day, wire })
}

impl Root {
    fn wrap(&self, p: &Paired, scope: &Scope) -> Result<Wrapped, Error> {
        wrap_stored(&p.key, scope, &p.pairing, self.day, self.row, &self.bytes)
    }

    pub fn reader(
        &self,
        route: Route,
        scope: &Scope,
        pairing: &Pairing,
        day: u32,
    ) -> Option<Reader> {
        if day < self.day {
            return None;
        }
        Some(Reader::hosted(route, &self.bytes, scope, pairing, day))
    }
}

pub enum DayRoots {}
pub enum EndToEnd {}

pub struct Roster<P = DayRoots> {
    protection: std::marker::PhantomData<P>,
    pub(crate) scope: Scope,
    pub(crate) route: Route,
    pub(crate) paired: HashMap<u64, Paired>,
    held: HashMap<(u64, u64), u32>,
    current: BTreeMap<u32, Root>,
    replaced: Vec<Root>,
    next_row: u64,
}

impl Roster<DayRoots> {
    pub fn new(scope: Scope, route: Route) -> Self {
        Self::empty(scope, route)
    }
}

impl Roster<EndToEnd> {
    pub fn encrypted(scope: Scope, route: Route) -> Self {
        Self::empty(scope, route)
    }
}

impl<P> Roster<P> {
    fn empty(scope: Scope, route: Route) -> Self {
        Self {
            protection: std::marker::PhantomData,
            scope,
            route,
            paired: HashMap::new(),
            held: HashMap::new(),
            current: BTreeMap::new(),
            replaced: vec![],
            next_row: 1,
        }
    }

    /// The caller resolves a live account through the ordinary scope gate.
    /// Return None for guests, disabled mesh or absent read permission.
    pub fn pair(
        &mut self,
        account: u64,
        device: u64,
        key: DeviceKey,
        gate: impl FnOnce(&Scope, u64, u64) -> Option<bool>,
    ) -> Result<Pairing, Error> {
        let send = gate(&self.scope, account, device).ok_or(Error::Invalid)?;
        if self.paired.contains_key(&device) {
            return Err(Error::Invalid);
        }
        for _ in 0..REDRAWS_MAX {
            let pairing = random::array()?;
            if !self.paired.values().any(|p| p.pairing == pairing) {
                self.paired.insert(
                    device,
                    Paired {
                        device,
                        account,
                        key,
                        pairing,
                        send,
                    },
                );
                return Ok(pairing);
            }
        }
        Err(Error::Random)
    }

    fn fresh(&mut self, day: u32) -> Result<Root, Error> {
        let row = self.next_row;
        self.next_row = row.checked_add(1).ok_or(Error::Length)?;
        let mut best = None;
        let mut fewest = usize::MAX;
        for _ in 0..REDRAWS_MAX {
            let bytes = Zeroizing::new(random::array()?);
            let mut ids = HashSet::with_capacity(self.paired.len());
            for paired in self.paired.values() {
                ids.insert(
                    Reader::hosted(self.route, &bytes, &self.scope, &paired.pairing, day)
                        .address()
                        .sender,
                );
            }
            let collisions = self.paired.len() - ids.len();
            if collisions < fewest {
                best = Some(Root { row, day, bytes });
                fewest = collisions;
            }
            if fewest == 0 {
                break;
            }
        }
        best.ok_or(Error::Random)
    }

    pub fn update_access(
        &mut self,
        device: u64,
        today: u32,
        gate: impl FnOnce(&Scope, u64, u64) -> Option<bool>,
    ) -> Result<(), Error> {
        let p = self.paired.get_mut(&device).ok_or(Error::Invalid)?;
        let Some(send) = gate(&self.scope, p.account, device) else {
            self.revoke(device, today)?;
            return Err(Error::Invalid);
        };
        p.send = send;
        Ok(())
    }
}

impl Roster<DayRoots> {
    pub fn refresh(
        &mut self,
        device: u64,
        today: u32,
        ahead: u32,
        gate: impl FnOnce(&Scope, u64, u64) -> Option<bool>,
    ) -> Result<Vec<Wrapped>, Error> {
        let end = today
            .checked_add(ahead)
            .filter(|_| ahead <= 30)
            .ok_or(Error::Length)?;
        self.update_access(device, today, gate)?;
        for day in today..=end {
            if !self.current.contains_key(&day) {
                let next = self.fresh(day)?;
                self.current.insert(day, next);
            }
        }
        let p = &self.paired[&device];
        let wrapped = self
            .current
            .range(today..=end)
            .map(|(_, r)| r.wrap(p, &self.scope))
            .collect::<Result<Vec<_>, _>>()?;
        let until = self.held.entry((p.account, device)).or_default();
        *until = (*until).max(end);
        Ok(wrapped)
    }
}

impl<P> Roster<P> {
    pub fn unpair_self(&mut self, device: u64) {
        self.paired.remove(&device);
    }

    pub fn remove_account(&mut self, account: u64, today: u32) -> Result<bool, Error> {
        self.remove(|a, _| a == account, today)
    }

    pub fn revoke(&mut self, device: u64, today: u32) -> Result<bool, Error> {
        self.remove(|_, d| d == device, today)
    }

    fn remove(&mut self, affected: impl Fn(u64, u64) -> bool, today: u32) -> Result<bool, Error> {
        self.paired.retain(|_, p| !affected(p.account, p.device));
        let rotate = self
            .held
            .iter()
            .any(|(&(a, d), &end)| end >= today && affected(a, d));
        if rotate {
            // Retire all exposed roots before any new draws. A randomness
            // failure blocks refresh and can never reissue an old root.
            let retired = self.current.split_off(&today);
            let days: Vec<_> = retired.keys().copied().collect();
            self.replaced.extend(retired.into_values());
            self.held.retain(|&(a, d), _| !affected(a, d));
            for day in days {
                let root = self.fresh(day)?;
                self.current.insert(day, root);
            }
        }
        Ok(rotate)
    }

    pub fn sweep(&mut self, today: u32, days_kept: u32) {
        let cutoff = today.saturating_sub(days_kept.clamp(1, 90));
        self.current.retain(|&d, _| d >= cutoff);
        self.replaced.retain(|r| r.day >= cutoff);
        self.held.retain(|_, end| *end >= today);
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = &Root> {
        self.current.values().chain(&self.replaced)
    }
}
