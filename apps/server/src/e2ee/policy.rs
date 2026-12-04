//! What a member commit may hold.

use rchat_e2ee::client::{Leaf, Staged};
use rchat_e2ee::codec::Kind;

/// The refusal of a commit the policy doesn't allow.
pub const NOT_ALLOWED: &str = "Commit not allowed";

/// What the delivery service allows a commit at the epoch it was made for.
pub struct Allowed<'a> {
    /// The proposals the service issued for the epoch, up to the committer's `after`.
    pub issued: &'a [Vec<u8>],
    /// The security removals pending at `after`: the commit must hold them.
    pub must_cover: &'a [Vec<u8>],
    /// The calling device's leaf, when it has one.
    pub caller_leaf: Option<u32>,
    /// The kind of the calling device.
    pub caller_kind: Kind,
    /// Leaves a commit may remove itself: of revoked devices, or of devices the group no
    /// longer holds.
    pub removable: &'a [u32],
    /// The group's leaves before the commit.
    pub leaves: &'a [Leaf],
}

/// Checks a member commit, staged against the group, against what is allowed.
pub fn member_commit(staged: &Staged, a: &Allowed<'_>) -> Result<(), &'static str> {
    let Some(committer) = staged.committer else {
        return Err(NOT_ALLOWED);
    };
    if a.caller_leaf != Some(committer) || a.caller_kind == Kind::Guest {
        return Err(NOT_ALLOWED);
    }
    if staged.by_value.iter().any(|kind| kind != "remove") {
        return Err(NOT_ALLOWED);
    }
    if !staged
        .removes_by_value
        .iter()
        .all(|leaf| a.removable.contains(leaf))
    {
        return Err(NOT_ALLOWED);
    }
    if !staged.refs.iter().all(|r| a.issued.contains(r))
        || !a.must_cover.iter().all(|r| staged.refs.contains(r))
    {
        return Err(NOT_ALLOWED);
    }
    if a.caller_kind == Kind::Compliance
        && !(staged.path && staged.refs.is_empty() && staged.by_value.is_empty())
    {
        return Err(NOT_ALLOWED);
    }
    let before = a.leaves.iter().find(|l| l.index == committer);
    let kept = staged
        .updated
        .iter()
        .filter(|l| l.index == committer)
        .all(|now| {
            before.is_some_and(|was| {
                was.identity == now.identity && was.signature_pub == now.signature_pub
            })
        });
    match kept {
        true => Ok(()),
        false => Err(NOT_ALLOWED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_e2ee::client::Holder;
    use rchat_e2ee::codec::Identity;

    fn leaf(index: u32, n: u8) -> Leaf {
        Leaf {
            index,
            identity: Identity {
                kind: Kind::Device,
                username: "ann".to_string(),
                device_id: format!("{n:02x}").repeat(16),
            },
            signature_pub: vec![n; 32],
        }
    }

    fn staged() -> Staged {
        Staged {
            epoch: 4,
            added: vec![Holder {
                identity: leaf(9, 9).identity,
                signature_pub: vec![9; 32],
            }],
            updated: Vec::new(),
            removed: vec![2],
            committer: Some(0),
            path: false,
            by_value: Vec::new(),
            refs: vec![vec![1], vec![2]],
            removes_by_value: Vec::new(),
        }
    }

    #[test]
    fn commits_hold_only_what_the_service_issued_and_all_it_must() {
        let leaves = [leaf(0, 1), leaf(1, 2), leaf(2, 3)];
        let issued = [vec![1], vec![2], vec![3]];
        let allowed = |must: &'static [Vec<u8>]| Allowed {
            issued: &issued,
            must_cover: must,
            caller_leaf: Some(0),
            caller_kind: Kind::Device,
            removable: &[2],
            leaves: &leaves,
        };
        assert_eq!(member_commit(&staged(), &allowed(&[])), Ok(()));
        let unknown = Staged {
            refs: vec![vec![1], vec![7]],
            ..staged()
        };
        assert!(member_commit(&unknown, &allowed(&[])).is_err());
        static MUST: [Vec<u8>; 1] = [Vec::new()];
        assert!(member_commit(&staged(), &allowed(&MUST)).is_err());
        for kind in ["add", "update", "psk", "reinit", "group_context_extensions"] {
            let by_value = Staged {
                by_value: vec![kind.to_string()],
                ..staged()
            };
            assert!(member_commit(&by_value, &allowed(&[])).is_err(), "{kind}");
        }
        let remove = Staged {
            by_value: vec!["remove".to_string()],
            removes_by_value: vec![2],
            ..staged()
        };
        assert_eq!(member_commit(&remove, &allowed(&[])), Ok(()));
        let live = Staged {
            removes_by_value: vec![1],
            ..remove.clone()
        };
        assert!(member_commit(&live, &allowed(&[])).is_err());
        let other = Staged {
            committer: Some(1),
            ..staged()
        };
        assert!(member_commit(&other, &allowed(&[])).is_err());
        let joined = Staged {
            committer: None,
            ..staged()
        };
        assert!(member_commit(&joined, &allowed(&[])).is_err());
        let renamed = Staged {
            path: true,
            updated: vec![Leaf {
                signature_pub: vec![7; 32],
                ..leaf(0, 1)
            }],
            ..staged()
        };
        assert!(member_commit(&renamed, &allowed(&[])).is_err());
        let rekeyed = Staged {
            path: true,
            updated: vec![leaf(0, 1)],
            ..staged()
        };
        assert_eq!(member_commit(&rekeyed, &allowed(&[])), Ok(()));
        let guest = Allowed {
            caller_kind: Kind::Guest,
            ..allowed(&[])
        };
        assert!(member_commit(&staged(), &guest).is_err());
        let compliance = Allowed {
            caller_kind: Kind::Compliance,
            ..allowed(&[])
        };
        assert!(member_commit(&staged(), &compliance).is_err());
        let own_update = Staged {
            refs: Vec::new(),
            removed: Vec::new(),
            added: Vec::new(),
            ..rekeyed
        };
        assert_eq!(member_commit(&own_update, &compliance), Ok(()));
    }
}
