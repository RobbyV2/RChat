//! Apply switch, domain and exact-origin rules before granting access to a service.

use std::collections::BTreeMap;

use crate::call::{Origin, Ports, VerifiedCall, valid_host};
use crate::health::{Dir, Gate, Why};
use crate::levels::Service;
use crate::psl::{List, public_suffix, registrable};
use crate::registry::{Fleet, WarmthStore};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Listed,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    Allow,
    Block,
    BlockIn,
}

/// For servers the role is this site's side of the relationship. A push from a
/// holder is inbound network traffic at the site whose members joined elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    All,
    Service(Service),
    AcceptMembers,
    JoinElsewhere,
    HoldCopies,
}

impl Scope {
    fn for_method(method: &str, dir: Dir) -> Option<Self> {
        match Service::of_method(method)? {
            Service::Servers => {
                let from_holder = method.starts_with("/rchat.fed.v1.ServerEventsService/");
                Some(if from_holder == (dir == Dir::Out) {
                    Self::AcceptMembers
                } else {
                    Self::JoinElsewhere
                })
            }
            Service::Rooms => Some(Self::HoldCopies),
            svc => Some(Self::Service(svc)),
        }
    }

    fn service(self) -> Option<Service> {
        match self {
            Self::All => None,
            Self::Service(svc) => Some(svc),
            Self::AcceptMembers | Self::JoinElsewhere => Some(Service::Servers),
            Self::HoldCopies => Some(Service::Rooms),
        }
    }
}

#[derive(Default)]
pub struct Policy {
    modes: BTreeMap<Scope, Mode>,
    hosts: BTreeMap<String, BTreeMap<Scope, Rule>>,
    domains: BTreeMap<String, BTreeMap<Scope, Rule>>,
}

impl Policy {
    pub fn set_mode(&mut self, scope: Scope, mode: Mode) {
        self.modes.insert(scope, mode);
    }

    pub fn set_host(&mut self, peer: &Origin, scope: Scope, rule: Rule) {
        self.hosts
            .entry(peer.authority().to_owned())
            .or_default()
            .insert(scope, rule);
    }

    /// A domain rule covers a whole registrable domain, on every port, without
    /// allowing one tenant to name its private suffix as a domain.
    pub fn set_domain(&mut self, domain: &str, scope: Scope, rule: Rule) -> bool {
        if !valid_host(domain)
            || public_suffix(domain, List::Full) == domain
            || registrable(domain, List::Full) != domain
        {
            return false;
        }
        self.domains
            .entry(domain.to_owned())
            .or_default()
            .insert(scope, rule);
        true
    }

    pub fn mode(&self, scope: Scope) -> Mode {
        self.modes.get(&scope).copied().unwrap_or_default()
    }

    pub fn permits(&self, peer: &Origin, method: &str, dir: Dir) -> bool {
        let Some(scope) = Scope::for_method(method, dir) else {
            return false;
        };
        let Some(svc) = scope.service() else {
            return false;
        };
        let site = self.mode(Scope::All);
        if site == Mode::Off {
            return false;
        }
        let mut service = self.mode(scope);
        if svc == Service::Reports && dir == Dir::Out && service == Mode::Off {
            // The switch controls intake. A local reporter can still choose to forward.
            service = Mode::Any;
        }
        if service == Mode::Off {
            return false;
        }
        let host = peer.authority();
        let domain = registrable(host, List::Full);
        let mut any_allow = false;
        let mut scoped_allow = false;
        for rules in [self.hosts.get(host), self.domains.get(domain)]
            .into_iter()
            .flatten()
        {
            for key in [Scope::All, Scope::Service(svc), scope] {
                match rules.get(&key) {
                    Some(Rule::Block) => return false,
                    Some(Rule::BlockIn) if dir == Dir::In => return false,
                    Some(Rule::Allow) => {
                        any_allow = true;
                        scoped_allow |= key == scope
                            || (key == Scope::All && matches!(scope, Scope::Service(_)));
                    }
                    Some(Rule::BlockIn) | None => {}
                }
            }
        }
        (site == Mode::Any || any_allow) && (service == Mode::Any || scoped_allow)
    }

    /// Return a fresh gate for each dispatch, including retries. A cached Origin
    /// must still be allowed by the current port set.
    pub fn outbound<W: WarmthStore>(
        &self,
        fleet: &mut Fleet<W>,
        ports: &Ports,
        peer: &Origin,
        method: &str,
        now: i64,
    ) -> Gate {
        if Origin::accept(peer.as_str(), ports).is_err() || !self.permits(peer, method, Dir::Out) {
            return Gate::No {
                why: Why::Blocked,
                until: None,
            };
        }
        let Some(svc) = Service::of_method(method) else {
            return Gate::No {
                why: Why::Version,
                until: None,
            };
        };
        let host = peer.authority();
        let gate = fleet.gate(host, svc, Dir::Out, now, None);
        if let Gate::No {
            why: Why::Hello | Why::Version,
            ..
        } = gate
            && let Some(row) = fleet.host(host)
        {
            let refresh = crate::health::refresh_gate(row, svc, now);
            let refresh =
                crate::registry::sibling_gate(refresh, fleet.siblings(host), svc, Dir::Out, now);
            if !refresh.go() {
                return refresh;
            }
        }
        gate
    }

    /// A service call needs an existing Hello and the actual signing key must
    /// still be current. Only the Hello handler can establish key continuity.
    pub fn incoming<'a, W: WarmthStore>(
        &self,
        fleet: &mut Fleet<W>,
        call: VerifiedCall<'a>,
        now: i64,
    ) -> Result<Incoming<'a>, Why> {
        let method = call.head().method.as_str();
        let svc = Service::of_method(method).ok_or(Why::Version)?;
        if svc == Service::Core || !self.permits(call.issuer(), method, Dir::In) {
            return Err(Why::Blocked);
        }
        let host = call.issuer().authority();
        let row = fleet
            .host(host)
            .filter(|h| h.caps.is_some())
            .ok_or(Why::Hello)?;
        if !row
            .keys
            .get(&call.head().kid)
            .is_some_and(|k| k.call && !k.retired && !k.seal_only)
        {
            return Err(Why::Identity);
        }
        match fleet.gate(host, svc, Dir::In, now, Some(call.head().hello_rev)) {
            Gate::Go => Ok(Incoming(call)),
            Gate::No { why, .. } => Err(why),
        }
    }
}

/// The issuer, method and bytes are inseparable, and the value is consumed on dispatch.
pub struct Incoming<'a>(VerifiedCall<'a>);

impl<'a> Incoming<'a> {
    pub fn issuer(&self) -> &Origin {
        self.0.issuer()
    }

    pub fn method(&self) -> &str {
        &self.0.head().method
    }

    pub fn take(self, method: &str) -> Option<(Origin, &'a [u8])> {
        (self.method() == method).then(|| (self.issuer().clone(), self.0.body()))
    }
}
