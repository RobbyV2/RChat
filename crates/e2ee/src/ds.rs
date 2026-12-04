//! The delivery service's view of a group: its public tree, the proposals it issues as the
//! group's external sender, and the checks a commit passes before it is logged.

use crate::Error;
use crate::client::{
    Gid, Holder, Leaf, Staged, binding, gid_of, holder, key, message, refused, sent, staged,
    tree_in,
};
use crate::codec::{Identity, RChatGroup};
use crate::profile::{RCHAT_EXT, SUITE, SignatureKeys};
use crate::store::{Crypto, Mem};
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _, VLBytes};
use openmls::prelude::{
    ExtensionType, ExternalProposal, GroupId, KeyPackage, KeyPackageIn, LeafNodeIndex,
    MlsMessageBodyIn, OpenMlsSignaturePublicKey, ProcessedMessageContent, ProposalStore,
    ProtocolVersion, PublicGroup, PublicMessageIn, SenderExtensionIndex, SignatureScheme,
    StagedCommit, Verifiable,
};
use openmls_traits::OpenMlsProvider;

/// The delivery service's signature key, the external sender of every group.
pub struct DsSigner(SignatureKeys);

impl DsSigner {
    /// The service's key of the seed `sk`.
    pub fn from_secret(sk: &[u8; 32]) -> DsSigner {
        DsSigner(SignatureKeys::from_seed(sk))
    }

    /// The public key, with its suite id.
    pub fn public(&self) -> Vec<u8> {
        self.0.public().to_vec()
    }

    /// Signs with the service's key; the signature starts with its suite id. Callers put their
    /// own label in `msg`.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.0.sign_bytes(msg)
    }
}

/// A group as its creator made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub gid: Gid,
    pub creator: Leaf,
    pub ext: RChatGroup,
    /// The signature keys of the group's external senders.
    pub external_senders: Vec<Vec<u8>>,
}

/// A proposal the delivery service issues, and the reference a commit names it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposed {
    pub message: Vec<u8>,
    pub r#ref: Vec<u8>,
}

/// The part of a Welcome that invites one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomePart {
    /// The reference of the KeyPackage the device was added with.
    pub key_package: Vec<u8>,
    pub welcome: Vec<u8>,
}

/// A commit that passed the checks, ready to merge.
pub struct Checked {
    pub staged: Staged,
    /// Whether a device joined with the commit.
    pub external: bool,
    commit: StagedCommit,
    tag: Vec<u8>,
    signer: Vec<u8>,
}

/// The public state of one group.
pub struct View {
    mem: Mem,
    gid: Gid,
    group: PublicGroup,
}

fn leaves(group: &PublicGroup) -> Result<Vec<Leaf>, Error> {
    group
        .members()
        .map(|m| {
            Ok(Leaf {
                index: m.index.u32(),
                identity: Identity::parse(m.credential.serialized_content())?,
                signature_pub: key(m.signature_key.as_slice())?,
            })
        })
        .collect()
}

// The fields of a group info message the library does not hand out: the confirmation tag (behind
// its length) and the leaf that signed it.
fn info_tail(info: &[u8]) -> Result<(Vec<u8>, u32), Error> {
    // version, wire format, then the group context: version, suite, group id, epoch, tree hash,
    // confirmed transcript hash, extensions.
    let mut rest = info.get(8..).ok_or(Error::Message)?;
    let skip = |rest: &mut &[u8]| {
        VLBytes::tls_deserialize(rest)
            .map(|_| ())
            .map_err(|_| Error::Message)
    };
    skip(&mut rest)?;
    rest = rest.get(8..).ok_or(Error::Message)?;
    for _ in 0..4 {
        skip(&mut rest)?;
    }
    let before = rest;
    skip(&mut rest)?;
    let tag = before[..before.len() - rest.len()].to_vec();
    let (signer, _) = rest.split_first_chunk::<4>().ok_or(Error::Message)?;
    Ok((tag, u32::from_be_bytes(*signer)))
}

impl View {
    /// Starts tracking a group from what its creator sent: the group's info and its tree.
    pub fn from_created(group_info: &[u8], tree: &[u8]) -> Result<(View, Created), Error> {
        let MlsMessageBodyIn::GroupInfo(info) = message(group_info)?.extract() else {
            return Err(Error::Message);
        };
        let mem = Mem::default();
        let (group, info) = PublicGroup::from_external(
            mem.crypto(),
            mem.storage(),
            tree_in(tree)?,
            info,
            ProposalStore::new(),
        )
        .map_err(refused)?;
        let extensions = info.extensions();
        if extensions.external_pub().is_none() || extensions.ratchet_tree().is_some() {
            return Err(Error::Message);
        }
        let gid = gid_of(group.group_id())?;
        let (ext, external_senders) = binding(group.group_context().extensions())?;
        let members = leaves(&group)?;
        let [creator] = members.as_slice() else {
            return Err(Error::Group);
        };
        if group.group_context().ciphersuite() != SUITE
            || group.group_context().epoch().as_u64() != 0
        {
            return Err(Error::Group);
        }
        let created = Created {
            gid,
            creator: creator.clone(),
            ext,
            external_senders,
        };
        Ok((View { mem, gid, group }, created))
    }

    /// Starts tracking a group at any epoch from its info and its tree, as a checkpoint keeps
    /// them.
    pub fn from_group_info(group_info: &[u8], tree: &[u8]) -> Result<View, Error> {
        let MlsMessageBodyIn::GroupInfo(info) = message(group_info)?.extract() else {
            return Err(Error::Message);
        };
        let mem = Mem::default();
        let (group, _) = PublicGroup::from_external(
            mem.crypto(),
            mem.storage(),
            tree_in(tree)?,
            info,
            ProposalStore::new(),
        )
        .map_err(refused)?;
        let gid = gid_of(group.group_id())?;
        Ok(View { mem, gid, group })
    }

    /// Reads a saved view back. A group whose keys are of an older suite is refused with
    /// `OlderSuite`: its members cannot take the service's proposals, and its commits do not
    /// verify.
    pub fn load(blob: &[u8]) -> Result<View, Error> {
        let (tag, mem) = Mem::from_blob(blob)?;
        let gid: Gid = tag.as_slice().try_into().map_err(|_| Error::Stored)?;
        let group = PublicGroup::load(mem.storage(), &GroupId::from_slice(&gid))
            .map_err(|_| Error::Stored)?
            .ok_or(Error::Stored)?;
        let current = group.group_context().ciphersuite() == SUITE
            && leaves(&group).is_ok()
            && binding(group.group_context().extensions()).is_ok();
        match current {
            true => Ok(View { mem, gid, group }),
            false => Err(Error::OlderSuite),
        }
    }

    pub fn save(&self) -> Vec<u8> {
        self.mem.blob(&self.gid)
    }

    pub fn gid(&self) -> Gid {
        self.gid
    }

    pub fn epoch(&self) -> u64 {
        self.group.group_context().epoch().as_u64()
    }

    pub fn leaves(&self) -> Result<Vec<Leaf>, Error> {
        leaves(&self.group)
    }

    pub fn tree(&self) -> Result<Vec<u8>, Error> {
        self.group
            .export_ratchet_tree()
            .tls_serialize_detached()
            .map_err(refused)
    }

    /// The stored proposals, by reference.
    pub fn pending(&self) -> Result<Vec<Vec<u8>>, Error> {
        Ok(self
            .group
            .queued_proposals(self.mem.storage())
            .map_err(refused)?
            .into_iter()
            .map(|(r, _)| r.as_slice().to_vec())
            .collect())
    }

    fn proposal_ref(&self, msg: &[u8]) -> Result<Vec<u8>, Error> {
        let protocol = message(msg)?
            .try_into_protocol_message()
            .map_err(|_| Error::Message)?;
        let processed = self
            .group
            .process_message(self.mem.crypto(), protocol)
            .map_err(refused)?;
        match processed.into_content() {
            ProcessedMessageContent::ProposalMessage(p) => {
                Ok(p.proposal_reference_ref().as_slice().to_vec())
            }
            _ => Err(Error::Message),
        }
    }

    /// A proposal to add the device a KeyPackage belongs to, and the KeyPackage's reference.
    pub fn add_proposal(&self, kp: &[u8], ds: &DsSigner) -> Result<(Proposed, Vec<u8>), Error> {
        let (package, info) = key_package(kp)?;
        let out = ExternalProposal::new_add::<Mem>(
            package,
            self.group.group_id().clone(),
            self.group.group_context().epoch(),
            &ds.0,
            SenderExtensionIndex::new(0),
        )
        .map_err(refused)?;
        let message = sent(&out)?;
        let r#ref = self.proposal_ref(&message)?;
        Ok((Proposed { message, r#ref }, info.r#ref))
    }

    /// A proposal to remove a leaf.
    pub fn remove_proposal(&self, leaf: u32, ds: &DsSigner) -> Result<Proposed, Error> {
        let out = ExternalProposal::new_remove::<Mem>(
            LeafNodeIndex::new(leaf),
            self.group.group_id().clone(),
            self.group.group_context().epoch(),
            &ds.0,
            SenderExtensionIndex::new(0),
        )
        .map_err(refused)?;
        let message = sent(&out)?;
        let r#ref = self.proposal_ref(&message)?;
        Ok(Proposed { message, r#ref })
    }

    /// Stores a proposal of this epoch so a later commit can name it. Returns its reference.
    pub fn store_proposal(&mut self, msg: &[u8]) -> Result<Vec<u8>, Error> {
        let protocol = message(msg)?
            .try_into_protocol_message()
            .map_err(|_| Error::Message)?;
        let processed = self
            .group
            .process_message(self.mem.crypto(), protocol)
            .map_err(refused)?;
        let ProcessedMessageContent::ProposalMessage(proposal) = processed.into_content() else {
            return Err(Error::Message);
        };
        let r#ref = proposal.proposal_reference_ref().as_slice().to_vec();
        self.group
            .add_proposal(self.mem.storage(), *proposal)
            .map_err(refused)?;
        Ok(r#ref)
    }

    /// Checks a commit against the group as it is, merging nothing.
    pub fn check_commit(&self, msg: &[u8]) -> Result<Checked, Error> {
        let MlsMessageBodyIn::PublicMessage(public) = message(msg)?.extract() else {
            return Err(Error::Message);
        };
        let tag = tag_of(&public)?;
        let processed = self
            .group
            .process_message(self.mem.crypto(), public)
            .map_err(refused)?;
        let sender = processed.sender().clone();
        let ProcessedMessageContent::StagedCommitMessage(commit) = processed.into_content() else {
            return Err(Error::Message);
        };
        let summary = staged(&commit, &sender, |i| {
            self.group.leaf(LeafNodeIndex::new(i)).is_some()
        })?;
        if summary
            .by_value
            .iter()
            .any(|k| k == "group_context_extensions" || k == "reinit" || k == "psk")
        {
            return Err(Error::Mls);
        }
        // The group's info for the new epoch is signed by the committer's leaf as the commit
        // leaves it.
        let signer = match (commit.update_path_leaf_node(), summary.committer) {
            (Some(node), _) => node.signature_key().as_slice().to_vec(),
            (None, Some(index)) => self
                .group
                .leaf(LeafNodeIndex::new(index))
                .ok_or(Error::Mls)?
                .signature_key()
                .as_slice()
                .to_vec(),
            (None, None) => return Err(Error::Mls),
        };
        Ok(Checked {
            external: summary.committer.is_none(),
            staged: summary,
            commit: *commit,
            tag,
            signer,
        })
    }

    /// Checks the group info a committer sent with a checked commit: it is signed by the
    /// committer, describes the epoch the commit starts, carries the group's external key and
    /// no tree.
    pub fn check_group_info(&self, gi: &[u8], checked: &Checked) -> Result<(), Error> {
        let MlsMessageBodyIn::GroupInfo(info) = message(gi)?.extract() else {
            return Err(Error::Message);
        };
        let (tag, signer) = info_tail(gi)?;
        let signed_by =
            OpenMlsSignaturePublicKey::new(checked.signer.clone().into(), SignatureScheme::ED25519)
                .map_err(refused)?;
        let info = info
            .verify(self.mem.crypto(), &signed_by)
            .map_err(refused)?;
        let extensions = info.extensions();
        let shaped = extensions.external_pub().is_some()
            && extensions.ratchet_tree().is_none()
            && !extensions.contains(ExtensionType::Unknown(RCHAT_EXT));
        let committer = checked.staged.committer.is_none_or(|index| index == signer);
        if !shaped
            || !committer
            || tag != checked.tag
            || info.group_context() != checked.commit.group_context()
        {
            return Err(Error::Message);
        }
        Ok(())
    }

    /// Moves the group into the epoch a checked commit starts.
    pub fn merge(&mut self, checked: Checked) -> Result<(), Error> {
        self.group
            .merge_commit(self.mem.storage(), checked.commit)
            .map_err(refused)
    }
}

fn tag_of(public: &PublicMessageIn) -> Result<Vec<u8>, Error> {
    public
        .confirmation_tag()
        .ok_or(Error::Message)?
        .tls_serialize_detached()
        .map_err(refused)
}

/// Cuts a Welcome into one Welcome for each device it invites, by KeyPackage reference.
pub fn trim_welcome(welcome: &[u8]) -> Result<Vec<WelcomePart>, Error> {
    // version, wire format and ciphersuite, then the secrets and the encrypted group info.
    let (head, mut rest) = welcome.split_at_checked(6).ok_or(Error::Message)?;
    // Reads one length-prefixed field: its content, and the bytes it took with its length.
    fn read<'a>(rest: &mut &'a [u8]) -> Result<(VLBytes, &'a [u8]), Error> {
        let before = *rest;
        let field = VLBytes::tls_deserialize(rest).map_err(|_| Error::Message)?;
        Ok((field, &before[..before.len() - rest.len()]))
    }
    if !matches!(message(welcome)?.extract(), MlsMessageBodyIn::Welcome(_)) {
        return Err(Error::Message);
    }
    let (secrets, _) = read(&mut rest)?;
    let info = rest;
    let mut entries = secrets.as_slice();
    let mut out = Vec::new();
    while !entries.is_empty() {
        let before = entries;
        let (new_member, _) = read(&mut entries)?;
        read(&mut entries)?;
        read(&mut entries)?;
        let entry = &before[..before.len() - entries.len()];
        let mut one = head.to_vec();
        VLBytes::new(entry.to_vec())
            .tls_serialize(&mut one)
            .map_err(refused)?;
        one.extend_from_slice(info);
        out.push(WelcomePart {
            key_package: new_member.as_slice().to_vec(),
            welcome: one,
        });
    }
    Ok(out)
}

/// What a KeyPackage says, once it passed the upload checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KpInfo {
    pub r#ref: Vec<u8>,
    pub not_before: u64,
    pub not_after: u64,
    pub identity: Identity,
    /// The leaf's signature key, with its suite id.
    pub signature_pub: Vec<u8>,
    pub last_resort: bool,
}

fn key_package(kp: &[u8]) -> Result<(KeyPackage, KpInfo), Error> {
    let crypto = Crypto::default();
    let package = KeyPackageIn::tls_deserialize_exact(kp)
        .map_err(|_| Error::KeyPackage)?
        .validate(&crypto, ProtocolVersion::Mls10)
        .map_err(|_| Error::KeyPackage)?;
    let leaf = package.leaf_node();
    let lifetime = package.life_time();
    let capable = leaf
        .capabilities()
        .extensions()
        .contains(&ExtensionType::Unknown(RCHAT_EXT));
    if package.ciphersuite() != SUITE || !capable || !lifetime.has_acceptable_range() {
        return Err(Error::KeyPackage);
    }
    let Holder {
        identity,
        signature_pub,
    } = holder(leaf).map_err(|_| Error::KeyPackage)?;
    let info = KpInfo {
        r#ref: package
            .hash_ref(&crypto)
            .map_err(refused)?
            .as_slice()
            .to_vec(),
        not_before: lifetime.not_before(),
        not_after: lifetime.not_after(),
        identity,
        signature_pub,
        last_resort: package.last_resort(),
    };
    Ok((package, info))
}

/// Whether a stored KeyPackage is of the profile's ciphersuite and keys. One that is not can
/// join no group made now.
pub fn current_key_package(kp: &[u8]) -> bool {
    let crypto = Crypto::default();
    KeyPackageIn::tls_deserialize_exact(kp)
        .ok()
        .and_then(|package| package.validate(&crypto, ProtocolVersion::Mls10).ok())
        .is_some_and(|package| package.ciphersuite() == SUITE)
}

/// Checks a KeyPackage as a device uploads it: the suite, the lifetime and its range, the leaf
/// signature, the credential, and the group binding among its capabilities.
pub fn check_key_package(kp: &[u8]) -> Result<KpInfo, Error> {
    key_package(kp).map(|(_, info)| info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_of_bare_keys_is_of_an_older_suite() {
        let blob = crate::fixtures::bare_group([4; 16]);
        assert!(matches!(View::load(&blob), Err(Error::OlderSuite)));
    }
}
