use crate::Mask;
use crate::hier::{Actor, Rank, Tier};
use crate::masks::MGMT;
use crate::registry::value;

pub const MANAGE_ADMINS: Mask = value("ManageAdmins");

/// Whether `a` may hand out, or take back, an admin mask of `mask` (management bits): staff and
/// owners any; anyone else with Manage admins whose own bits cover it.
fn covers(a: &Actor, mask: Mask) -> bool {
    match a.rank.tier {
        Tier::Staff | Tier::Owner => true,
        Tier::Outside | Tier::Plain | Tier::Role | Tier::Admin => {
            a.bits & MANAGE_ADMINS != 0 && mask & MGMT & !a.bits == 0
        }
    }
}

/// Whether `a` may make `target` an admin with `mask`: a mask `a` covers. Who may be one at all
/// (a member, on P2P not an owner) is the caller's to check.
pub fn may_appoint(a: &Actor, _target: &Rank, mask: Mask) -> bool {
    covers(a, mask)
}

/// Whether `a` may change the mask of the admin `target` from `old` to `new`: both covered, and
/// an owner's only by an owner or staff.
pub fn may_set(a: &Actor, target: &Rank, old: Mask, new: Mask) -> bool {
    owner_by_owner(a, target) && covers(a, old) && covers(a, new)
}

/// Whether `a` may take admin from `target`, whose mask is `mask`: covered, and an owner's only
/// by an owner or staff.
pub fn may_revoke(a: &Actor, target: &Rank, mask: Mask) -> bool {
    owner_by_owner(a, target) && covers(a, mask)
}

fn owner_by_owner(a: &Actor, target: &Rank) -> bool {
    target.tier != Tier::Owner || matches!(a.rank.tier, Tier::Owner | Tier::Staff)
}

#[cfg(test)]
mod tests {
    use super::{MANAGE_ADMINS, may_appoint, may_revoke, may_set};
    use crate::hier::{Actor, Rank, Tier, outranks};
    use crate::registry::value;

    const KICK: u64 = value("Kick");
    const SERVER: u64 = value("ManageServer");

    fn admin(mask: u64) -> Rank<'static> {
        Rank {
            admin_mask: mask,
            ..Rank::of(Tier::Admin)
        }
    }

    fn actor(rank: Rank<'static>, bits: u64) -> Actor<'static> {
        Actor { rank, bits }
    }

    #[test]
    fn admins_appoint_and_revoke_within_what_they_hold() {
        let owner = actor(Rank::of(Tier::Owner), 0);
        let staff = actor(Rank::of(Tier::Staff), 0);
        let lesser = actor(admin(MANAGE_ADMINS | KICK), MANAGE_ADMINS | KICK);
        let plain = Rank::of(Tier::Plain);
        assert!(may_appoint(&owner, &plain, SERVER | KICK));
        assert!(may_appoint(&lesser, &plain, KICK));
        assert!(!may_appoint(&lesser, &plain, SERVER));
        assert!(!may_appoint(&actor(admin(KICK), KICK), &plain, KICK));
        assert!(may_appoint(&staff, &plain, SERVER | KICK));
        assert!(may_revoke(&lesser, &admin(KICK), KICK));
        assert!(!may_revoke(&lesser, &admin(SERVER), SERVER));
        assert!(!may_revoke(&lesser, &Rank::of(Tier::Owner), 0));
        assert!(may_revoke(&owner, &Rank::of(Tier::Owner), 0));
        assert!(may_revoke(&staff, &Rank::of(Tier::Owner), 0));
        assert!(may_set(&lesser, &admin(KICK), KICK, KICK | MANAGE_ADMINS));
        assert!(!may_set(&lesser, &admin(KICK), KICK, SERVER));
        assert!(!may_set(&lesser, &Rank::of(Tier::Owner), 0, KICK));
    }

    #[test]
    fn admins_never_outrank_each_other() {
        assert!(!outranks(&admin(KICK | SERVER), &admin(KICK)));
        assert!(!outranks(&admin(KICK), &admin(KICK | SERVER)));
        assert!(outranks(&Rank::of(Tier::Owner), &admin(KICK)));
        assert!(outranks(&admin(KICK), &Rank::of(Tier::Role)));
    }
}
