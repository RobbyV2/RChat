//! Mesh keys never go over the radio. Pair online under the authenticated
//! instance KEM key. Derive per-day identifiers from the epoch or room roots.

use crate::{SUITE, frame::Head};
use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey, SharedSecret};
use rchat_crypto::{Error, hash};
use zeroize::{Zeroize, Zeroizing};

pub type KeyId = [u8; 32];
pub type Route = [u8; 4];
pub type Id = [u8; 3];

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Scope(String);

impl Scope {
    pub fn parse(name: &str) -> Option<Self> {
        if name.is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
            return None;
        }
        Some(Self(name.to_owned()))
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

#[derive(Clone)]
pub struct DeviceKey(SharedSecret);

impl DeviceKey {
    /// The ciphertext goes in the authenticated pairing request.
    pub fn pair(instance: &EncapsulationKey) -> Result<(Self, Vec<u8>), Error> {
        if instance.suite() != SUITE || !instance.suite().info().constrained {
            return Err(Error::Unsupported);
        }
        let exchange = instance.encapsulate()?;
        let ciphertext = exchange.encode();
        Ok((Self(exchange.secret), ciphertext))
    }

    pub fn accept(instance: &DecapsulationKey, ciphertext: &[u8]) -> Result<Self, Error> {
        if instance.suite() != SUITE || !instance.suite().info().constrained {
            return Err(Error::Unsupported);
        }
        instance.decapsulate_encoded(ciphertext).map(Self)
    }

    pub(crate) fn derive(&self, label: &str, ctx: &[&[u8]]) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(expand(self.0.as_bytes(), label, ctx))
    }

    pub(crate) fn uplink(&self, day: u32) -> Zeroizing<[u8; 32]> {
        self.derive("rchat mesh uplink v1", &[&day.to_be_bytes()])
    }

    /// Authenticate a frame for one day without exposing the uplink key.
    pub fn check_uplink(&self, bytes: &[u8], day: u32) -> bool {
        crate::seal::check_uplink(bytes, &self.uplink(day))
    }

    pub fn downlink(&self, day: u32) -> Zeroizing<[u8; 32]> {
        self.derive("rchat mesh downlink v1", &[&day.to_be_bytes()])
    }
}

// All inputs are fixed-width or validated against the two-byte length before
// use. Mesh roots are 32 bytes. Only the first HKDF-Expand block is needed.
fn expand<const N: usize>(root: &[u8; 32], label: &str, ctx: &[&[u8]]) -> [u8; N] {
    let mut info = Vec::new();
    for field in std::iter::once(label.as_bytes()).chain(ctx.iter().copied()) {
        info.extend_from_slice(&(field.len() as u16).to_be_bytes());
        info.extend_from_slice(field);
    }
    let block = Zeroizing::new(hash::hmac(SUITE.info().kdf, root, &[&info, &[1]]));
    block[..N].try_into().expect("fixed mesh key length")
}

pub fn route_of(instance_id: &str) -> Route {
    let mut state = hash::Sha256Stream::new();
    state.update(b"rchat mesh route v1\0");
    state.update(instance_id.as_bytes());
    state.finish()[..4].try_into().expect("route prefix")
}

pub fn room_route(salt: &[u8; 32], day: u32) -> Route {
    expand(salt, "rchat mesh route v1", &[&day.to_be_bytes()])
}

pub fn room_mesh_topic(route: Route, day: u32) -> String {
    let hex: String = route.iter().map(|b| format!("{b:02x}")).collect();
    format!("/rchat/1/m-{hex}-{day}/proto")
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address {
    pub route: Route,
    pub space: Id,
    pub sender: Id,
    pub day: u32,
    pub p2p: bool,
}

impl Address {
    pub fn of(h: &Head) -> Self {
        Self {
            route: h.route,
            space: h.space,
            sender: h.sender,
            day: h.day(),
            p2p: h.p2p,
        }
    }

    /// An instance can build this address without receiving the message key.
    pub fn e2e(
        route: Route,
        ids_root: &[u8; 32],
        scope: &Scope,
        device_id: &[u8],
        day: u32,
    ) -> Option<Self> {
        if device_id.is_empty() || device_id.len() > 1024 {
            return None;
        }
        let d = day.to_be_bytes();
        Some(Self {
            p2p: false,
            route,
            day,
            space: expand(ids_root, "rchat mesh space id v1", &[scope.bytes(), &d]),
            sender: expand(
                ids_root,
                "rchat mesh sender id v1",
                &[scope.bytes(), device_id, &d],
            ),
        })
    }
}

/// An opening key for one sender. Hosted readers do not get an uplink key.
pub struct Reader {
    pub(crate) address: Address,
    pub(crate) key: [u8; 32],
    pub(crate) room_tag: Option<[u8; 32]>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.key.zeroize();
        self.room_tag.zeroize();
    }
}

impl Reader {
    pub fn address(&self) -> Address {
        self.address
    }

    /// Stable for the lifetime of the actual key, including the days on which
    /// an offline device continues using its last day root.
    pub fn id(&self) -> KeyId {
        expand(&self.key, "rchat mesh local key id v1", &[])
    }

    pub fn hosted(
        route: Route,
        root: &[u8; 32],
        scope: &Scope,
        pairing: &[u8; 16],
        day: u32,
    ) -> Self {
        Self {
            address: Address {
                p2p: false,
                route,
                day,
                space: expand(root, "rchat mesh space id v1", &[scope.bytes()]),
                sender: expand(root, "rchat mesh sender id v1", &[pairing]),
            },
            key: expand(root, "rchat mesh key v1", &[pairing]),
            room_tag: None,
        }
    }

    pub fn e2e(
        route: Route,
        mesh_root: &[u8; 32],
        ids_root: &[u8; 32],
        scope: &Scope,
        device_id: &[u8],
        day: u32,
    ) -> Option<Self> {
        let address = Address::e2e(route, ids_root, scope, device_id, day)?;
        let secret = Zeroizing::new(expand::<32>(
            mesh_root,
            "rchat mesh scope v1",
            &[scope.bytes()],
        ));
        Some(Self {
            address,
            key: expand(
                &secret,
                "rchat mesh key v1",
                &[device_id, &day.to_be_bytes()],
            ),
            room_tag: None,
        })
    }

    pub fn room(salt: &[u8; 32], mesh_key: &[u8; 32], scope: &Scope, day: u32) -> Self {
        let d = day.to_be_bytes();
        Self {
            address: Address {
                route: room_route(salt, day),
                p2p: true,
                day,
                space: expand(mesh_key, "rchat mesh space id v1", &[scope.bytes(), &d]),
                sender: expand(mesh_key, "rchat mesh sender id v1", &[&d]),
            },
            key: expand(mesh_key, "rchat mesh key v1", &[&d]),
            room_tag: Some(expand(mesh_key, "rchat mesh uplink v1", &[&d])),
        }
    }
}
