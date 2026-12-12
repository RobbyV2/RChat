//! A rolling one-hour window. Drop expired failures in insertion order.
//! Only the address gets a refund after a committed registration. A held
//! valid code can never reset an entire network's failure allowance.

use rchat_crypto::{Error, hash, random};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use zeroize::Zeroizing;

const HOUR: u64 = 3600;
const HOT_NETWORKS: usize = 50;
const HOT_FAILURES: usize = 5;
const MAX_EVENTS: usize = 500_000;
type Bucket = [u8; 16];

#[derive(Clone, Copy)]
pub(super) struct Peer {
    address: Bucket,
    network: Bucket,
}

#[derive(Default)]
struct Count {
    failures: usize,
    refunded: usize,
    wait_until: u64,
}

impl Count {
    fn fail(&mut self, now: u64, free: usize) {
        self.failures += 1;
        let over = self.failures.saturating_sub(free);
        if over > 0 {
            let wait = (1u64 << over.min(12)).min(HOUR);
            self.wait_until = now.saturating_add(wait);
        }
    }

    fn expire(&mut self) -> bool {
        if self.refunded > 0 {
            self.refunded -= 1;
        } else {
            self.failures = self.failures.saturating_sub(1);
        }
        self.refunded == 0 && self.failures == 0
    }
}

pub struct Throttle {
    secret: Zeroizing<[u8; 32]>,
    events: VecDeque<(u64, Peer)>,
    addresses: HashMap<Bucket, Count>,
    networks: HashMap<Bucket, Count>,
    hot_networks: usize,
    clock: u64,
    per_address: usize,
    per_network: usize,
}

impl Throttle {
    pub fn new() -> Result<Self, Error> {
        Self::with_limits(150, 300)
    }

    pub fn with_limits(per_address: usize, per_network: usize) -> Result<Self, Error> {
        if !(10..=10_000).contains(&per_address) || !(10..=100_000).contains(&per_network) {
            return Err(Error::Length);
        }
        Ok(Self {
            secret: Zeroizing::new(random::array()?),
            events: VecDeque::new(),
            addresses: HashMap::new(),
            networks: HashMap::new(),
            hot_networks: 0,
            clock: 0,
            per_address,
            per_network,
        })
    }

    fn peer(&self, address: IpAddr) -> Peer {
        let bucket = |bytes: &[u8]| {
            let digest = hash::hmac(
                hash::Hash::Sha256,
                &self.secret[..],
                &[b"regcode:\0", bytes],
            );
            digest[..16].try_into().expect("bucket prefix")
        };
        match address.to_canonical() {
            IpAddr::V4(v4) => Peer {
                address: bucket(&v4.octets()),
                network: bucket(&v4.octets()[..3]),
            },
            IpAddr::V6(v6) => Peer {
                address: bucket(&v6.octets()[..8]),
                network: bucket(&v6.octets()[..6]),
            },
        }
    }

    pub fn sweep(&mut self, now: u64) {
        self.clock = self.clock.max(now);
        while self
            .events
            .front()
            .is_some_and(|(at, _)| self.clock - *at >= HOUR)
        {
            let (_, peer) = self.events.pop_front().expect("front");
            if let Some(a) = self.addresses.get_mut(&peer.address)
                && a.expire()
            {
                self.addresses.remove(&peer.address);
            }
            if let Some(n) = self.networks.get_mut(&peer.network) {
                if n.failures == HOT_FAILURES {
                    self.hot_networks -= 1;
                }
                if n.expire() {
                    self.networks.remove(&peer.network);
                }
            }
        }
    }

    pub(super) fn admit(&mut self, ip: IpAddr, now: u64) -> Result<Peer, u64> {
        self.sweep(now);
        if self.events.len() >= MAX_EVENTS {
            return Err(60);
        }
        let peer = self.peer(ip);
        let wait = [
            self.addresses.get(&peer.address),
            self.networks.get(&peer.network),
        ]
        .into_iter()
        .flatten()
        .map(|n| n.wait_until.saturating_sub(self.clock))
        .max()
        .unwrap_or(0);
        if wait > 0 { Err(wait) } else { Ok(peer) }
    }

    pub(super) fn fail(&mut self, peer: Peer, now: u64) {
        self.sweep(now);
        if self.events.len() >= MAX_EVENTS {
            return;
        }
        let free = if self.hot_networks >= HOT_NETWORKS {
            (self.per_network / 2).max(self.per_address)
        } else {
            self.per_network
        };
        self.events.push_back((self.clock, peer));
        self.addresses
            .entry(peer.address)
            .or_default()
            .fail(self.clock, self.per_address);
        let net = self.networks.entry(peer.network).or_default();
        net.fail(self.clock, free);
        if net.failures == HOT_FAILURES {
            self.hot_networks += 1;
        }
    }

    pub(super) fn registered(&mut self, peer: Peer, now: u64) {
        self.sweep(now);
        if let Some(a) = self.addresses.get_mut(&peer.address) {
            let n = a.failures.min(2);
            a.failures -= n;
            a.refunded += n;
            if a.failures <= self.per_address {
                a.wait_until = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn one_ipv6_network_cannot_trip_hot_mode() {
        let mut t = Throttle::new().unwrap();
        for i in 0..200 {
            let ip = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, i, 0, 0, 0, 1));
            let p = t.admit(ip, 100).ok().unwrap();
            t.fail(p, 100);
        }
        assert_eq!(t.hot_networks, 1);
        t.sweep(3700);
        assert_eq!(
            (t.hot_networks, t.addresses.len(), t.networks.len()),
            (0, 0, 0)
        );
    }

    #[test]
    fn a_classroom_fits_in_hot_mode() {
        let mut t = Throttle::new().unwrap();
        for i in 0..50u8 {
            for _ in 0..5 {
                let p = t.admit(IpAddr::from([10, 0, i, 1]), 1).ok().unwrap();
                t.fail(p, 1);
            }
        }
        let ip = IpAddr::from([10, 1, 1, 1]);
        let p = t.admit(ip, 1).ok().unwrap();
        for _ in 0..120 {
            let class = t.admit(ip, 10).ok().unwrap();
            t.fail(class, 10);
        }
        for _ in 0..60 {
            assert!(t.admit(ip, 11).is_ok());
            t.registered(p, 11);
        }
        assert_eq!(t.addresses[&p.address].failures, 0);
        assert_eq!(t.networks[&p.network].failures, 120);
        for _ in 0..31 {
            t.fail(p, 12);
        }
        assert_eq!(t.admit(ip, 12).err(), Some(2));
        assert!(t.admit(ip, 14).is_ok());
    }

    #[test]
    fn mapped_v4_and_ordinary_v4_share_allowances() {
        let mut t = Throttle::with_limits(10, 50).unwrap();
        let ip = IpAddr::from([192, 0, 2, 4]);
        let p = t.admit(ip, 1).ok().unwrap();
        for _ in 0..11 {
            t.fail(p, 1);
        }
        assert_eq!(
            t.admit("::ffff:192.0.2.4".parse().unwrap(), 1).err(),
            Some(2)
        );
        t.sweep(3601);
        assert!(t.admit(ip, 3601).is_ok());
    }
}
