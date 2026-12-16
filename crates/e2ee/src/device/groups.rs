//! A device's encryption groups as it keeps them: each group's MLS state at its current epoch,
//! each epoch's secrets with when it started and ended, the window keys of disappearing
//! messages, and the map of which device held which leaf when. A merge is written whole or not
//! at all.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::core::{Core, Done, Fail};
use super::host::{Host, Key, Part, Sealed, Sealing, Store, StoreName, Vault, Write};
use super::records::{StoredExport, group_aad};
use super::windows::{self, Ratchet, StoredWindow};
use crate::client::{CommitOut, Gid, Incoming, Leaf, Staged};
use crate::codec::{self, Kind, RChatGroup};

/// How long the call root of an epoch that ended stays in memory while a call watches the group.
pub const FRAME_KEY_GRACE_MS: u64 = 10_000;
/// The newest highest-seen marks a group keeps.
const SEEN_MAX: usize = 64;

/// Which device held a leaf, from one epoch to another (`to` is `None` while it still does).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeafInterval {
    pub leaf: u32,
    pub device: String,
    /// base64url
    pub signature_pub: String,
    pub from: u64,
    pub to: Option<u64>,
}

/// The highest message id the page saw in an epoch, and when that epoch ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenMark {
    pub epoch: u64,
    pub highest_id: u64,
    pub end: Option<u64>,
}

/// What the page tracks of a group: the last handshake read, when the epoch started and when
/// this device last committed (instance seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupMeta {
    pub gid: String,
    pub epoch: u64,
    pub after: u64,
    pub at: u64,
    pub own_at: Option<u64>,
}

/// A group as stored, its MLS state sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredGroup {
    pub gid: String,
    pub epoch: u64,
    #[serde(default)]
    pub after: u64,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub own_at: Option<u64>,
    pub blob: Sealed,
    #[serde(default)]
    pub leaf_map: Vec<LeafInterval>,
    #[serde(default)]
    pub seen: Vec<SeenMark>,
}

// A group's facts as a page reads them, whatever else the record holds.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaOnly {
    gid: Option<String>,
    epoch: Option<u64>,
    after: Option<u64>,
    at: Option<u64>,
    own_at: Option<u64>,
}

/// One epoch's secrets, opened.
#[derive(Clone, PartialEq, Eq)]
pub struct EpochSecrets {
    pub epoch: u64,
    pub content: Zeroizing<Vec<u8>>,
    pub ephemeral: Zeroizing<Vec<u8>>,
    pub call: Zeroizing<Vec<u8>>,
    pub start: i64,
    pub end: Option<i64>,
}

/// A leaf as the group names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberLeaf {
    pub index: u32,
    pub kind: Kind,
    pub username: String,
    pub device_id: String,
    /// With its suite id.
    pub signature_pub: Vec<u8>,
}

impl MemberLeaf {
    fn of(l: &Leaf) -> MemberLeaf {
        MemberLeaf {
            index: l.index,
            kind: l.identity.kind,
            username: l.identity.username.clone(),
            device_id: l.identity.device_id.clone(),
            signature_pub: l.signature_pub.clone(),
        }
    }
}

/// What a handshake message was: a proposal, now stored, or a commit held until it is merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageOut {
    Proposal {
        r#ref: String,
    },
    Commit {
        staged: Staged,
        leaves: Vec<MemberLeaf>,
    },
}

/// A commit of this device's own, before the delivery service took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnCommit {
    pub commit: Vec<u8>,
    pub group_info: Vec<u8>,
    pub welcome: Option<Vec<u8>>,
    pub staged: Staged,
}

impl OwnCommit {
    fn of(c: CommitOut) -> OwnCommit {
        let CommitOut {
            commit,
            group_info,
            welcome,
            staged,
        } = c;
        OwnCommit {
            commit,
            group_info,
            welcome,
            staged,
        }
    }
}

/// A group a Welcome joined, held until the page keeps or drops it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joined {
    pub gid: String,
    pub ext: RChatGroup,
    pub external_senders: Vec<Vec<u8>>,
    pub leaves: Vec<MemberLeaf>,
}

/// The leaf map after an epoch: intervals of device and compliance leaves, closed at the epoch
/// before the one where their leaf went or changed hands, opened for new ones.
pub fn next_leaf_map(
    prev: &[LeafInterval],
    leaves: &[MemberLeaf],
    epoch: u64,
) -> Vec<LeafInterval> {
    let signed: Vec<&MemberLeaf> = leaves.iter().filter(|l| l.kind != Kind::Guest).collect();
    let same = |i: &LeafInterval, l: &MemberLeaf| {
        i.leaf == l.index
            && i.device == l.device_id
            && i.signature_pub == codec::b64u(&l.signature_pub)
    };
    let mut out: Vec<LeafInterval> = prev
        .iter()
        .map(
            |i| match i.to.is_none() && !signed.iter().any(|l| same(i, l)) {
                true => LeafInterval {
                    to: Some(i.from.max(epoch.saturating_sub(1))),
                    ..i.clone()
                },
                false => i.clone(),
            },
        )
        .collect();
    let opened: Vec<LeafInterval> = signed
        .iter()
        .filter(|l| !out.iter().any(|i| i.to.is_none() && same(i, l)))
        .map(|l| LeafInterval {
            leaf: l.index,
            device: l.device_id.clone(),
            signature_pub: codec::b64u(&l.signature_pub),
            from: epoch,
            to: None,
        })
        .collect();
    out.extend(opened);
    out
}

fn gid_bytes(gid: &str) -> Done<Gid> {
    codec::unhex(gid)
        .and_then(|b| b.try_into().ok())
        .ok_or(Fail::Protocol(crate::Error::NoGroup))
}

fn prefix(gid: &str) -> Vec<Part> {
    vec![Part::Text(gid.to_owned())]
}

impl<H: Host> Core<H> {
    pub(crate) fn device_secs(&self) -> u64 {
        self.host().device_now_ms() / 1000
    }

    async fn seal_export(
        &self,
        sealing: Sealing,
        gid: &str,
        e: &EpochSecrets,
    ) -> Done<StoredExport> {
        Ok(StoredExport {
            gid: gid.to_owned(),
            epoch: e.epoch,
            content: self
                .seal_with(sealing, &group_aad("content", gid, e.epoch), &e.content)
                .await?,
            ephemeral: self
                .seal_with(sealing, &group_aad("ephemeral", gid, e.epoch), &e.ephemeral)
                .await?,
            call: self
                .seal_with(sealing, &group_aad("call", gid, e.epoch), &e.call)
                .await?,
            start: e.start,
            end: e.end,
        })
    }

    async fn seal_window(&self, sealing: Sealing, r: &Ratchet) -> Done<StoredWindow> {
        let aad =
            super::records::window_aad(&r.gid, r.epoch, u64::from(r.timer), u64::from(r.window));
        Ok(StoredWindow {
            gid: r.gid.clone(),
            epoch: r.epoch,
            timer: r.timer,
            window: r.window,
            key: self.seal_with(sealing, &aad, &r.key[..]).await?,
            start: r.start,
            end: r.end,
            derived_at: r.derived_at,
        })
    }

    fn put(
        &self,
        store: StoreName,
        row: &impl Serialize,
    ) -> Done<Write<<H::Store as Store>::Value>> {
        Ok(Write::Put {
            store,
            key: None,
            value: self.host().store().value(row)?,
        })
    }

    /// Every export kept for a group, oldest first, whether or not the device holds the group:
    /// epochs a backup or another device filled in open messages too. Empty when one does not
    /// open.
    pub async fn exports_of(&self, sealing: Sealing, gid: &str) -> Done<Vec<EpochSecrets>> {
        let rows: Vec<StoredExport> = self
            .host()
            .store()
            .all(StoreName::Exports, Some(&prefix(gid)))
            .await?;
        let mut out = Vec::new();
        for e in rows {
            let open = |field: &'static str, s: &Sealed| {
                let aad = group_aad(field, gid, e.epoch);
                let s = s.clone();
                async move { self.host().vault().open(sealing, &aad, &s).await }
            };
            let (Some(content), Some(ephemeral), Some(call)) = (
                open("content", &e.content).await?,
                open("ephemeral", &e.ephemeral).await?,
                open("call", &e.call).await?,
            ) else {
                return Ok(Vec::new());
            };
            out.push(EpochSecrets {
                epoch: e.epoch,
                content: Zeroizing::new(content),
                ephemeral: Zeroizing::new(ephemeral),
                call: Zeroizing::new(call),
                start: e.start,
                end: e.end,
            });
        }
        Ok(out)
    }

    /// Writes `exports` of `gid` over the ones kept.
    async fn replace_exports(
        &self,
        sealing: Sealing,
        gid: &str,
        exports: &[EpochSecrets],
    ) -> Done<()> {
        let mut changes = Vec::new();
        for e in exports {
            changes.push(self.put(
                StoreName::Exports,
                &self.seal_export(sealing, gid, e).await?,
            )?);
        }
        Ok(self.host().store().write(changes).await?)
    }

    /// Every window key kept for a group; the ones that don't open are left out.
    pub async fn read_windows(&self, sealing: Sealing, gid: &str) -> Done<Vec<Ratchet>> {
        let rows: Vec<StoredWindow> = self
            .host()
            .store()
            .all(StoreName::Windows, Some(&prefix(gid)))
            .await?;
        let mut out = Vec::new();
        for r in rows {
            let aad = super::records::window_aad(
                &r.gid,
                r.epoch,
                u64::from(r.timer),
                u64::from(r.window),
            );
            let Some(key) = self.host().vault().open(sealing, &aad, &r.key).await? else {
                continue;
            };
            let Ok(key) = <[u8; 32]>::try_from(key.as_slice()) else {
                continue;
            };
            out.push(Ratchet {
                gid: r.gid,
                epoch: r.epoch,
                timer: r.timer,
                window: r.window,
                key: Zeroizing::new(key),
                start: r.start,
                end: r.end,
                derived_at: r.derived_at,
            });
        }
        Ok(out)
    }

    /// Keeps the window keys `put` and deletes the ones `gone` names, together.
    pub async fn write_windows(
        &self,
        sealing: Sealing,
        put: &[Ratchet],
        gone: &[Ratchet],
    ) -> Done<()> {
        let mut changes = Vec::new();
        for r in put {
            changes.push(self.put(StoreName::Windows, &self.seal_window(sealing, r).await?)?);
        }
        for r in gone {
            changes.push(Write::Delete {
                store: StoreName::Windows,
                key: Key::Parts(vec![
                    Part::Text(r.gid.clone()),
                    Part::Num(r.epoch),
                    Part::Num(u64::from(r.timer)),
                ]),
            });
        }
        Ok(self.host().store().write(changes).await?)
    }

    /// The window keys of a group as kept, stepped to now: keys whose time is up are deleted
    /// before anything is read from them.
    pub async fn ratchets(&self, sealing: Sealing, gid: &str) -> Done<Vec<Ratchet>> {
        let kept = self.read_windows(sealing, gid).await?;
        let now = self.device_secs();
        let (mut live, mut moved, mut gone) = (Vec::new(), Vec::new(), Vec::new());
        for r in kept {
            match windows::advance(&r, now)? {
                None => gone.push(r),
                Some(next) => {
                    if next.window != r.window {
                        moved.push(next.clone());
                    }
                    live.push(next);
                }
            }
        }
        if !moved.is_empty() || !gone.is_empty() {
            self.write_windows(sealing, &moved, &gone).await?;
        }
        Ok(live)
    }

    /// The groups this device keeps, as the page tracks them, without opening anything sealed.
    pub async fn groups(&self) -> Done<Vec<GroupMeta>> {
        let rows: Vec<MetaOnly> = self.host().store().all(StoreName::Groups, None).await?;
        Ok(rows
            .into_iter()
            .filter_map(|g| {
                Some(GroupMeta {
                    gid: g.gid?,
                    epoch: g.epoch?,
                    after: g.after.unwrap_or(0),
                    at: g.at.unwrap_or(0),
                    own_at: g.own_at,
                })
            })
            .collect())
    }

    /// The leaf map of a kept group.
    pub(crate) async fn leaf_map(&self, gid: &str) -> Done<Vec<LeafInterval>> {
        Ok(self
            .group_row(gid)
            .await?
            .map(|g| g.leaf_map)
            .unwrap_or_default())
    }

    async fn group_row(&self, gid: &str) -> Done<Option<StoredGroup>> {
        Ok(self
            .host()
            .store()
            .get(StoreName::Groups, &Key::text(gid))
            .await?)
    }

    /// A group with every export kept for it; `None` when there is none or it doesn't open.
    pub(crate) async fn read_group(
        &self,
        sealing: Sealing,
        gid: &str,
    ) -> Done<Option<(StoredGroup, Zeroizing<Vec<u8>>, Vec<EpochSecrets>)>> {
        let Some(group) = self.group_row(gid).await? else {
            return Ok(None);
        };
        let Some(blob) = self
            .host()
            .vault()
            .open(sealing, &group_aad("blob", gid, group.epoch), &group.blob)
            .await?
        else {
            return Ok(None);
        };
        let rows: Vec<StoredExport> = self
            .host()
            .store()
            .all(StoreName::Exports, Some(&prefix(gid)))
            .await?;
        let exports = self.exports_of(sealing, gid).await?;
        if exports.len() != rows.len() {
            return Ok(None);
        }
        Ok(Some((group, Zeroizing::new(blob), exports)))
    }

    /// Loads every kept group into the engine, and moves what an earlier layout kept: an
    /// epoch's ephemeral root becomes the window keys of its current epoch, and the call roots
    /// of ended epochs are wiped.
    pub(crate) async fn load_groups(&self, sealing: Sealing) -> Done<()> {
        let ids = self.host().store().keys(StoreName::Groups, None).await?;
        for id in ids {
            let Key::Text(gid) = id else {
                continue;
            };
            let Some((group, blob, exports)) = self.read_group(sealing, &gid).await? else {
                continue;
            };
            // A group that doesn't load is read again from the log or joined again.
            let _ = self.with_mls(|m| m.import_group(&blob));
            let rooted: Vec<&EpochSecrets> =
                exports.iter().filter(|e| !e.ephemeral.is_empty()).collect();
            if !rooted.is_empty() {
                let current = rooted
                    .iter()
                    .find(|e| e.epoch == group.epoch && e.end.is_none());
                let have = self.read_windows(sealing, &gid).await?;
                if let Some(cur) = current
                    && !have.iter().any(|r| r.epoch == cur.epoch)
                    && let Ok(root) = <[u8; 32]>::try_from(cur.ephemeral.as_slice())
                {
                    let start = u64::try_from(cur.start).unwrap_or(0);
                    let made =
                        windows::first_ratchets(&gid, cur.epoch, &root, start, self.device_secs())?;
                    self.write_windows(sealing, &made, &[]).await?;
                }
                let wiped: Vec<EpochSecrets> = rooted
                    .iter()
                    .map(|e| EpochSecrets {
                        ephemeral: Zeroizing::new(Vec::new()),
                        ..(*e).clone()
                    })
                    .collect();
                self.replace_exports(sealing, &gid, &wiped).await?;
            }
            let ended: Vec<EpochSecrets> = exports
                .iter()
                .filter(|e| e.end.is_some() && !e.call.is_empty())
                .map(|e| EpochSecrets {
                    ephemeral: Zeroizing::new(Vec::new()),
                    call: Zeroizing::new(Vec::new()),
                    ..e.clone()
                })
                .collect();
            if !ended.is_empty() {
                self.replace_exports(sealing, &gid, &ended).await?;
            }
        }
        Ok(())
    }

    // Keeps the group as the engine now holds it: its state at the current epoch, that epoch's
    // secrets starting at `at`, the end of the epoch kept before, and the leaf map.
    async fn keep_group(&self, gid: &str, at: u64, after: u64, own: bool) -> Done<u64> {
        let (_, sealing) = self.ready().await?;
        let g = gid_bytes(gid)?;
        let facts = self.group_row(gid).await?;
        let (secrets, leaves, blob) = self.with_mls(|m| {
            Ok::<_, crate::Error>((m.exports(&g)?, m.members(&g)?, m.export_group(&g)?))
        })??;
        let windows = windows::first_ratchets(
            gid,
            secrets.epoch,
            &secrets.ephemeral,
            at,
            self.device_secs(),
        )?;
        let leaves: Vec<MemberLeaf> = leaves.iter().map(MemberLeaf::of).collect();
        let prev_epoch = facts.as_ref().map(|f| f.epoch);
        if let Some(prev) = prev_epoch
            && prev != secrets.epoch
            && self.watching(gid)
            && let Some(e) = self
                .exports_of(sealing, gid)
                .await?
                .into_iter()
                .find(|e| e.epoch == prev)
            && !e.call.is_empty()
        {
            self.hold_call_root(gid, prev, &e.call);
        }
        let seen = self.take_seen(gid);
        let mut marks = facts.as_ref().map_or_else(Vec::new, |f| f.seen.clone());
        if let Some((epoch, highest_id)) = seen
            && Some(epoch) == prev_epoch
        {
            marks.push(SeenMark {
                epoch,
                highest_id,
                end: Some(at),
            });
        }
        let over = marks.len().saturating_sub(SEEN_MAX);
        marks.drain(..over);
        let start = i64::try_from(at).unwrap_or(i64::MAX);
        let current = EpochSecrets {
            epoch: secrets.epoch,
            content: Zeroizing::new(secrets.content.to_vec()),
            ephemeral: Zeroizing::new(Vec::new()),
            call: Zeroizing::new(secrets.call.to_vec()),
            start,
            end: None,
        };
        let group = StoredGroup {
            gid: gid.to_owned(),
            epoch: secrets.epoch,
            after: after.max(facts.as_ref().map_or(0, |f| f.after)),
            at,
            own_at: match own {
                true => Some(at),
                false => facts.as_ref().and_then(|f| f.own_at),
            },
            blob: self
                .seal_with(sealing, &group_aad("blob", gid, secrets.epoch), &blob)
                .await?,
            leaf_map: next_leaf_map(
                facts.as_ref().map_or(&[][..], |f| &f.leaf_map),
                &leaves,
                secrets.epoch,
            ),
            seen: marks,
        };
        let closing = prev_epoch.filter(|p| *p != secrets.epoch);
        let mut changes = vec![
            self.put(StoreName::Groups, &group)?,
            self.put(
                StoreName::Exports,
                &self.seal_export(sealing, gid, &current).await?,
            )?,
        ];
        for r in &windows {
            changes.push(self.put(StoreName::Windows, &self.seal_window(sealing, r).await?)?);
        }
        if let Some(prev) = closing {
            let end = Some(start);
            let key = Key::Parts(vec![Part::Text(gid.to_owned()), Part::Num(prev)]);
            let kept: Option<StoredExport> =
                self.host().store().get(StoreName::Exports, &key).await?;
            if let Some(kept) = kept {
                let ended = StoredExport {
                    end: kept.end.or(end),
                    call: self
                        .seal_with(sealing, &group_aad("call", gid, prev), &[])
                        .await?,
                    ..kept
                };
                changes.push(self.put(StoreName::Exports, &ended)?);
            }
            let open: Vec<StoredWindow> = self
                .host()
                .store()
                .all(
                    StoreName::Windows,
                    Some(&[Part::Text(gid.to_owned()), Part::Num(prev)]),
                )
                .await?;
            for r in open.into_iter().filter(|r| r.end.is_none()) {
                let ended = StoredWindow { end: Some(at), ..r };
                changes.push(self.put(StoreName::Windows, &ended)?);
            }
        }
        self.host().store().write(changes).await?;
        Ok(secrets.epoch)
    }

    async fn forget_group(&self, gid: &str) -> Done<()> {
        if let Ok(g) = gid_bytes(gid) {
            let _ = self.with_mls(|m| m.forget(&g));
        }
        self.take_seen(gid);
        self.drop_stored_group(gid).await
    }

    async fn drop_stored_group(&self, gid: &str) -> Done<()> {
        let changes = vec![
            Write::Delete {
                store: StoreName::Groups,
                key: Key::text(gid),
            },
            Write::DeletePrefix {
                store: StoreName::Exports,
                prefix: prefix(gid),
            },
            Write::DeletePrefix {
                store: StoreName::Windows,
                prefix: prefix(gid),
            },
        ];
        Ok(self.host().store().write(changes).await?)
    }

    // A step that took this device out of the group forgets the group.
    async fn removed_or<T>(&self, gid: &str, out: Result<T, crate::Error>) -> Done<T> {
        match out {
            Err(crate::Error::Removed) => {
                self.forget_group(gid).await?;
                Err(Fail::Protocol(crate::Error::Removed))
            }
            other => Ok(other?),
        }
    }

    /// Starts group `gid` bound to `ext` with the delivery service `ds_pub` as its external
    /// sender: its info and its tree. It is kept once the delivery service took it (`keep`).
    pub async fn create(
        &self,
        gid: &str,
        ext: &RChatGroup,
        ds_pub: &[u8],
    ) -> Done<(Vec<u8>, Vec<u8>)> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        Ok(self.with_mls(|m| m.create_group(g, ext, ds_pub))??)
    }

    /// Keeps a group this device created or joined by Welcome, at `at` (instance seconds).
    pub async fn keep(&self, gid: &str, at: u64, after: u64) -> Done<u64> {
        let (row, sealing) = self.ready().await?;
        let epoch = self.keep_group(gid, at, after, false).await?;
        self.persist_packages(&row, sealing).await?;
        Ok(epoch)
    }

    /// Reads handshake `msg`: a proposal is stored, a commit held for `merge`.
    pub async fn stage(&self, gid: &str, msg: &[u8]) -> Done<StageOut> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        let (leaves, out) =
            self.with_mls(|m| Ok::<_, crate::Error>((m.members(&g)?, m.stage(&g, msg)?)))??;
        Ok(match out {
            Incoming::Proposal { r#ref } => StageOut::Proposal {
                r#ref: codec::hex(&r#ref),
            },
            Incoming::Commit(staged) => StageOut::Commit {
                staged,
                leaves: leaves.iter().map(MemberLeaf::of).collect(),
            },
        })
    }

    /// Merges the commit `stage` read, logged as handshake `after` at `at`.
    pub async fn merge(&self, gid: &str, at: u64, after: u64) -> Done<u64> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        let merged = self.with_mls(|m| m.merge(&g))?;
        self.removed_or(gid, merged).await?;
        self.keep_group(gid, at, after, false).await
    }

    pub async fn discard(&self, gid: &str) -> Done<()> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        self.with_mls(|m| m.discard(&g))
    }

    /// Commits exactly the stored proposals `refs` (hex); `path` renews this device's keys too.
    pub async fn commit(&self, gid: &str, refs: &[String], path: bool) -> Done<OwnCommit> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        let refs: Vec<Vec<u8>> = refs
            .iter()
            .map(|r| codec::unhex(r).ok_or(Fail::Protocol(crate::Error::Message)))
            .collect::<Done<_>>()?;
        let made = self.with_mls(|m| match path {
            true => m.self_update(&g, &refs),
            false => m.commit_refs(&g, &refs, false),
        })??;
        Ok(OwnCommit::of(made))
    }

    /// Takes effect of this device's own commit or join, logged as handshake `after` at `at`.
    pub async fn confirm(&self, gid: &str, at: u64, after: u64) -> Done<u64> {
        let (row, sealing) = self.ready().await?;
        let g = gid_bytes(gid)?;
        let confirmed = self.with_mls(|m| m.confirm(&g))?;
        self.removed_or(gid, confirmed).await?;
        let epoch = self.keep_group(gid, at, after, true).await?;
        self.persist_packages(&row, sealing).await?;
        Ok(epoch)
    }

    /// Joins by Welcome with the tree of its epoch; held until `keep` or `drop_group`.
    pub async fn join_welcome(&self, welcome: &[u8], tree: &[u8]) -> Done<Joined> {
        self.ready().await?;
        let joined = self.with_mls(|m| m.join_welcome(welcome, tree))??;
        let leaves = self.with_mls(|m| m.members(&joined.gid))??;
        Ok(Joined {
            gid: codec::hex(&joined.gid),
            ext: joined.ext.clone(),
            external_senders: joined.external_senders.clone(),
            leaves: leaves.iter().map(MemberLeaf::of).collect(),
        })
    }

    /// Joins group `gid` again with a commit of this device's own, from its info and tree; it
    /// takes effect at `confirm`.
    pub async fn external_join(
        &self,
        gid: &str,
        group_info: &[u8],
        tree: &[u8],
    ) -> Done<OwnCommit> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        let made = self.with_mls(|m| {
            m.discard(&g);
            m.external_join(group_info, tree)
        })??;
        Ok(OwnCommit::of(made))
    }

    pub async fn members(&self, gid: &str) -> Done<Vec<MemberLeaf>> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        let leaves = self.with_mls(|m| m.members(&g))??;
        Ok(leaves.iter().map(MemberLeaf::of).collect())
    }

    /// What the group is bound to, and its external senders' keys.
    pub async fn binding(&self, gid: &str) -> Done<(RChatGroup, Vec<Vec<u8>>)> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        Ok(self.with_mls(|m| m.binding(&g))??)
    }

    /// The group's current epoch and this device's leaf in it.
    pub async fn position(&self, gid: &str) -> Done<Option<(u64, u32)>> {
        self.ready().await?;
        let g = gid_bytes(gid)?;
        self.with_mls(|m| m.epoch(&g).zip(m.own_leaf(&g)))
    }

    /// Notes the highest message id the page saw in the group's current epoch.
    pub fn note_seen(&self, gid: &str, epoch: u64, id: u64) {
        self.mark_seen(gid, epoch, id);
    }

    /// Forgets the group here and in storage.
    pub async fn drop_group(&self, gid: &str) -> Done<()> {
        self.forget_group(gid).await
    }

    /// Puts a group back as it is stored, after a join that turned out not to be the group's;
    /// without a stored one the engine forgets it.
    pub async fn restore_group(&self, gid: &str) -> Done<()> {
        let (_, sealing) = self.ready().await?;
        let g = gid_bytes(gid)?;
        match self.read_group(sealing, gid).await? {
            Some((_, blob, _)) => {
                self.with_mls(|m| m.import_group(&blob))??;
            }
            None => self.with_mls(|m| m.forget(&g))?,
        }
        Ok(())
    }

    /// Whether this device keeps group `gid`.
    pub async fn holds(&self, gid: &str) -> Done<bool> {
        Ok(self.group_row(gid).await?.is_some())
    }

    /// Forgets the secrets of epochs that ended before `at` (instance seconds), with their
    /// window keys: messages of those epochs no longer open here. Answers how many went.
    pub async fn forget_before(&self, at: i64) -> Done<usize> {
        let rows: Vec<StoredExport> = self.host().store().all(StoreName::Exports, None).await?;
        let gone: Vec<(String, u64)> = rows
            .into_iter()
            .filter(|e| e.end.is_some_and(|end| end < at))
            .map(|e| (e.gid, e.epoch))
            .collect();
        let mut changes = Vec::new();
        for (gid, epoch) in &gone {
            changes.push(Write::Delete {
                store: StoreName::Exports,
                key: Key::Parts(vec![Part::Text(gid.clone()), Part::Num(*epoch)]),
            });
            changes.push(Write::DeletePrefix {
                store: StoreName::Windows,
                prefix: vec![Part::Text(gid.clone()), Part::Num(*epoch)],
            });
        }
        self.host().store().write(changes).await?;
        self.clear_roots();
        Ok(gone.len())
    }

    /// The groups that keep window keys.
    pub async fn window_groups(&self) -> Done<Vec<String>> {
        let keys = self.host().store().keys(StoreName::Windows, None).await?;
        let mut out: Vec<String> = Vec::new();
        for k in keys {
            if let Key::Parts(parts) = k
                && let Some(Part::Text(gid)) = parts.first()
                && !out.contains(gid)
            {
                out.push(gid.clone());
            }
        }
        Ok(out)
    }

    /// Deletes the window keys whose time is up, by this device's clock. Answers how many groups
    /// still keep some.
    pub async fn sweep_windows(&self) -> Done<usize> {
        let (_, sealing) = self.ready().await?;
        let mut kept = 0;
        for gid in self.window_groups().await? {
            if !self.ratchets(sealing, &gid).await?.is_empty() {
                kept += 1;
            }
        }
        Ok(kept)
    }

    /// The call roots of a group's ended epochs this device holds in memory, by epoch.
    pub fn held_call_roots(&self, gid: &str) -> BTreeMap<u64, Zeroizing<Vec<u8>>> {
        self.call_roots(gid)
    }
}
