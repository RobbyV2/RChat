use crate::Mask;
use crate::hier::{self, Actor};
use crate::registry::value;
use crate::rules::Ruleset;

pub const CREATE: Mask = value("CreateInvites");
pub const MANAGE: Mask = value("ManageInvites");

/// What an invite asks of who uses it: nothing but itself (a link, or a P2P code), or a password.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Link,
    Password,
}

/// Whether `bits` make an invite of `kind` under `r`: a link takes one of `r.link_makers`
/// (Create invites, and on hosted servers Manage invites too), a password Manage invites.
pub fn may_create(bits: Mask, kind: Kind, r: &Ruleset) -> bool {
    match kind {
        Kind::Link => bits & r.link_makers != 0,
        Kind::Password => bits & MANAGE != 0,
    }
}

/// Whether `a` may revoke an invite `issuer` made (`own`: `a` made it). Their own always;
/// another's with the bit `r` names and a rank above the issuer (while the order guard is on, a
/// strict superset of the issuer's management bits instead).
pub fn may_revoke(a: &Actor, issuer: &Actor, own: bool, guard: bool, r: &Ruleset) -> bool {
    own || hier::may_moderate(a, issuer, r.invite_manager, guard)
}

#[cfg(test)]
mod tests {
    use super::{CREATE, Kind, MANAGE, may_create, may_revoke};
    use crate::hier::{Actor, Rank, Tie, Tier};
    use crate::registry::value;
    use crate::rules::{HOSTED, P2P_V5};

    fn role(pos: i64, bits: u64) -> Actor<'static> {
        Actor {
            rank: Rank {
                tier: Tier::Role,
                pos,
                tie: Tie::Int(1),
                admin_mask: 0,
            },
            bits,
        }
    }

    #[test]
    fn links_need_create_or_manage_and_passwords_manage() {
        assert!(may_create(CREATE, Kind::Link, &HOSTED));
        assert!(may_create(MANAGE, Kind::Link, &HOSTED));
        assert!(!may_create(value("ManageServer"), Kind::Link, &HOSTED));
        assert!(may_create(MANAGE, Kind::Password, &HOSTED));
        assert!(!may_create(CREATE, Kind::Password, &HOSTED));
        assert!(may_create(CREATE, Kind::Link, &P2P_V5));
        assert!(!may_create(MANAGE, Kind::Link, &P2P_V5));
    }

    #[test]
    fn another_members_invite_needs_the_manager_bit_and_a_higher_rank() {
        let server = value("ManageServer");
        let issuer = role(1, CREATE);
        assert!(may_revoke(&role(0, 0), &issuer, true, false, &HOSTED));
        assert!(may_revoke(&role(2, MANAGE), &issuer, false, false, &HOSTED));
        assert!(!may_revoke(
            &role(1, MANAGE),
            &issuer,
            false,
            false,
            &HOSTED
        ));
        assert!(!may_revoke(
            &role(2, server),
            &issuer,
            false,
            false,
            &HOSTED
        ));
        assert!(may_revoke(&role(2, server), &issuer, false, false, &P2P_V5));
        assert!(!may_revoke(
            &role(2, MANAGE),
            &issuer,
            false,
            false,
            &P2P_V5
        ));
        assert!(may_revoke(
            &role(0, MANAGE | CREATE),
            &issuer,
            false,
            true,
            &HOSTED
        ));
        assert!(!may_revoke(
            &role(9, MANAGE),
            &role(1, MANAGE),
            false,
            true,
            &HOSTED
        ));
        let staff = Actor {
            rank: Rank::of(Tier::Staff),
            bits: 0,
        };
        assert!(may_revoke(&staff, &issuer, false, false, &HOSTED));
    }
}
