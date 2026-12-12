//! Where an upload's bytes go. Three levels decide: the site (the instance's operator), the place
//! (a server's managers, or a P2P room's managers through its config register), and the uploader.
//! A level can only narrow what the level above leaves. `decide` is the only way to make a
//! `Placement`, and the upload code takes one, so nothing is stored without passing here.

#![forbid(unsafe_code)]

mod rows;

pub use rows::{RowsError, Scope, parse_rows};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What is being stored. Each class has its own row at every level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Attachment,
    VoiceMessage,
    AccountPicture,
    AccountAnimation,
    MemberPicture,
    ServerPicture,
    Banner,
    Emoji,
    Sticker,
    PreviewImage,
    Backup,
    HistoryArchive,
    ClientBuild,
}

pub const CLASSES: [Class; 13] = [
    Class::Attachment,
    Class::VoiceMessage,
    Class::AccountPicture,
    Class::AccountAnimation,
    Class::MemberPicture,
    Class::ServerPicture,
    Class::Banner,
    Class::Emoji,
    Class::Sticker,
    Class::PreviewImage,
    Class::Backup,
    Class::HistoryArchive,
    Class::ClientBuild,
];

impl Class {
    /// Whether this class may be published in the clear on `store` when the place is public and
    /// its managers chose it. Everything else reaches a public network only as ciphertext. History
    /// archives are never clear on Arweave: moderation can't reach a permanent copy.
    pub fn may_be_clear(self, store: Store) -> bool {
        match self {
            Class::HistoryArchive => store == Store::Ipfs,
            Class::AccountPicture
            | Class::AccountAnimation
            | Class::MemberPicture
            | Class::ServerPicture
            | Class::Banner
            | Class::Emoji
            | Class::Sticker
            | Class::ClientBuild => true,
            Class::Attachment | Class::VoiceMessage | Class::PreviewImage | Class::Backup => false,
        }
    }
}

/// Where bytes live. `Instance` is the operator's own storage (database chunks or S3, the
/// operator's backend choice). `Ipfs` is the instance's IPFS node, pinned there (and at the
/// operator's pinning service when one is set), with Filecoin tiers when the class has them.
/// `Arweave` is permanent and paid by the instance's wallet. `Own` is the uploader's own IPFS node
/// or pinning service. `Peers` is a P2P room's holders, over authenticated sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Store {
    Instance,
    Ipfs,
    Arweave,
    Own,
    Peers,
}

pub const STORES: [Store; 5] = [
    Store::Instance,
    Store::Ipfs,
    Store::Arweave,
    Store::Own,
    Store::Peers,
];

impl Store {
    pub fn public_network(self) -> bool {
        matches!(self, Store::Ipfs | Store::Arweave | Store::Own)
    }
    pub fn paid_by_instance(self) -> bool {
        matches!(self, Store::Instance | Store::Ipfs | Store::Arweave)
    }
    /// Copies there can't be deleted.
    pub fn permanent(self) -> bool {
        matches!(self, Store::Arweave)
    }
}

/// The encryption level of the place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Plain,
    Sealed,
    EndToEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tiers {
    /// Days without a read before a copy moves to Filecoin warm storage; 0 = at once.
    pub warm_after_days: u16,
    /// Days without a read before a sealed Filecoin copy is made and the warm one dropped.
    pub cold_after_days: Option<u16>,
}

/// One class's row at the site or place level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub allowed: BTreeSet<Store>,
    pub default: Store,
    pub forced: Option<Store>,
    /// Public places may publish this class in the clear (only where `Class::may_be_clear`).
    pub clear_when_public: bool,
    pub tiers: Option<Tiers>,
    pub also_pin_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub rows: Vec<(Class, Row)>,
    /// What the operator has set up: stores without it are shown, turned off, with the reason.
    pub ready: BTreeSet<Store>,
    pub upload_max: u64,
}

/// Why a store is not offered, for the UI and for refusals. `At` says which level decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    Guest,
    NotSetUp(Store),
    Site,
    Place,
    Forced(At),
    NotInP2p,
    NeedsInstance,
    /// The uploader's device has no IPFS node of its own (a browser without the extension).
    NeedsApp,
    /// A P2P room's members can't read an instance's own storage.
    InstanceInP2p,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Site,
    Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyHome {
    /// In the message envelope or the signed room event: only members' devices hold it.
    Envelope,
    /// In the instance's key store: the instance can read it, public networks can't.
    Instance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exposure {
    Clear,
    Ciphertext(KeyHome),
}

/// Who asks. Guests never upload; the hidden site admin is an account like any other here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uploader {
    Account,
    Guest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask<'a> {
    pub class: Class,
    /// The uploader's own instance, if any.
    pub site: Option<&'a Site>,
    /// The place's narrowing (a server's rows, or a P2P room's register); None for account-wide
    /// classes such as account pictures and backups.
    pub place: Option<&'a [(Class, Row)]>,
    pub p2p: bool,
    pub level: Level,
    pub public_place: bool,
    /// The uploader's device has an IPFS node of its own (the apps, or the browser extension).
    pub own_node: bool,
    /// The uploader's saved choice for the class, then a per-upload choice, if any.
    pub saved: Option<Store>,
    pub this_upload: Option<Store>,
    pub uploader: Uploader,
    pub size: u64,
}

/// The decided placement. Fields are private: only `decide` makes one.
#[derive(Debug, PartialEq, Eq)]
pub struct Placement {
    class: Class,
    store: Store,
    size: u64,
    pin_remote: bool,
    exposure: Exposure,
    size_cap: Option<u64>,
    tiers: Option<Tiers>,
    pad: bool,
}

impl Placement {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn pin_remote(&self) -> bool {
        self.pin_remote
    }

    pub fn publish_archive(&self, closed_at: u64, now: u64, delay_days: u16) -> bool {
        self.class == Class::HistoryArchive
            && self.store == Store::Ipfs
            && self.exposure == Exposure::Clear
            && (1..=3650).contains(&delay_days)
            && now
                .checked_sub(closed_at)
                .is_some_and(|age| age >= u64::from(delay_days) * 86400)
    }

    pub fn class(&self) -> Class {
        self.class
    }
    pub fn store(&self) -> Store {
        self.store
    }
    pub fn exposure(&self) -> Exposure {
        self.exposure
    }
    pub fn size_cap(&self) -> Option<u64> {
        self.size_cap
    }
    pub fn tiers(&self) -> Option<Tiers> {
        self.tiers
    }
    /// Pad the stored size to fixed steps (public stores show sizes).
    pub fn pad(&self) -> bool {
        self.pad
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Guest,
    Unavailable {
        store: Store,
        why: Off,
    },
    /// A level forces a store that is off right now.
    Paused {
        store: Store,
        at: At,
    },
    /// No default is open and the uploader picked nothing.
    NoStore,
    TooLarge {
        max: u64,
    },
}

fn row(rows: &[(Class, Row)], class: Class) -> Option<&Row> {
    rows.iter().find(|(c, _)| *c == class).map(|(_, r)| r)
}

/// The stores levels force for this ask (site, place). In a hosted place both bind every store;
/// in a P2P room the room register's binds every store and the member's site's binds the stores it
/// pays for.
fn forces(ask: &Ask) -> (Option<Store>, Option<Store>) {
    let site = ask
        .site
        .and_then(|s| row(&s.rows, ask.class))
        .and_then(|r| r.forced);
    let place = ask
        .place
        .and_then(|p| row(p, ask.class))
        .and_then(|r| r.forced);
    (site, place)
}

/// The force that also acts as the default: the site's, then the place's, in a hosted place; the
/// room's in a P2P room.
fn forced_default(ask: &Ask) -> Option<(Store, At)> {
    let (site, place) = forces(ask);
    if ask.p2p {
        place.map(|s| (s, At::Place))
    } else {
        site.map(|s| (s, At::Site))
            .or(place.map(|s| (s, At::Place)))
    }
}

fn state_of(ask: &Ask, store: Store) -> Result<(), Off> {
    if ask.uploader == Uploader::Guest {
        return Err(Off::Guest);
    }
    let site_row = ask.site.and_then(|s| row(&s.rows, ask.class));
    let place_row = ask.place.and_then(|p| row(p, ask.class));
    if !ask.p2p && site_row.is_none() {
        return Err(Off::NeedsInstance);
    }
    if store == Store::Peers && !ask.p2p {
        return Err(Off::NotInP2p);
    }
    if store == Store::Instance && ask.p2p {
        return Err(Off::InstanceInP2p);
    }
    if store == Store::Own && !ask.own_node {
        return Err(Off::NeedsApp);
    }
    if store.paid_by_instance() {
        let Some(site) = ask.site else {
            return Err(Off::NeedsInstance);
        };
        if !site.ready.contains(&store) {
            return Err(Off::NotSetUp(store));
        }
        if !site_row.is_some_and(|r| r.allowed.contains(&store)) {
            return Err(Off::Site);
        }
    } else if !ask.p2p
        && let Some(r) = site_row
        && !r.allowed.contains(&store)
    {
        return Err(Off::Site);
    }
    let (site_force, place_force) = forces(ask);
    let site_binds = !ask.p2p || store.paid_by_instance();
    if let Some(f) = site_force
        && site_binds
        && f != store
    {
        return Err(Off::Forced(At::Site));
    }
    // In a hosted place the site's force wins over a server's rows, whenever either was saved.
    let site_wins = !ask.p2p && site_force == Some(store);
    if !site_wins {
        if let Some(r) = place_row
            && !r.allowed.contains(&store)
        {
            return Err(Off::Place);
        }
        if let Some(f) = place_force
            && f != store
        {
            return Err(Off::Forced(At::Place));
        }
    }
    Ok(())
}

/// Every store offered for an ask, with why each other one is off. The settings page and the
/// upload menu read this, so what they show is what `decide` accepts.
pub fn offer(ask: &Ask) -> Vec<(Store, Result<(), Off>)> {
    STORES.iter().map(|&s| (s, state_of(ask, s))).collect()
}

pub fn decide(ask: &Ask) -> Result<Placement, Refusal> {
    if ask.uploader == Uploader::Guest {
        return Err(Refusal::Guest);
    }
    let open = |s: Store| state_of(ask, s).is_ok();
    let site_row = ask.site.and_then(|s| row(&s.rows, ask.class));
    let place_row = ask.place.and_then(|p| row(p, ask.class));
    let store = match (ask.this_upload, ask.saved) {
        (Some(s), _) if open(s) => s,
        (Some(s), _) => {
            return Err(Refusal::Unavailable {
                store: s,
                why: state_of(ask, s).unwrap_err(),
            });
        }
        (None, Some(s)) if open(s) => s,
        _ => {
            // A forced store first, then the place's default, then the site's (hosted only), then
            // the P2P defaults; never any other open store, so a permanent store is used only when
            // someone picked it or a level made it the default.
            let forced = forced_default(ask);
            let candidates = [
                forced.map(|(s, _)| s),
                place_row.map(|r| r.default),
                if ask.p2p {
                    None
                } else {
                    site_row.map(|r| r.default)
                },
                if ask.p2p { Some(Store::Peers) } else { None },
                if ask.p2p { Some(Store::Own) } else { None },
            ];
            match candidates.into_iter().flatten().find(|&s| open(s)) {
                Some(s) => s,
                None => {
                    return Err(match forced {
                        Some((store, at)) => match state_of(ask, store) {
                            Err(Off::NotSetUp(_)) => Refusal::Paused { store, at },
                            Err(why) => Refusal::Unavailable { store, why },
                            Ok(()) => Refusal::NoStore,
                        },
                        None => Refusal::NoStore,
                    });
                }
            }
        }
    };
    let size_cap = match (store.paid_by_instance(), ask.site) {
        (true, Some(site)) => Some(site.upload_max),
        _ => None,
    };
    if let Some(max) = size_cap
        && ask.size > max
    {
        return Err(Refusal::TooLarge { max });
    }
    let site_clear = site_row.is_some_and(|r| r.clear_when_public);
    let place_clear = match ask.place {
        Some(_) => place_row.is_some_and(|r| r.clear_when_public),
        None => !ask.p2p,
    };
    let clear_ok = ask.class.may_be_clear(store)
        && ask.public_place
        && ask.level == Level::Plain
        && place_clear
        && (site_clear || (ask.p2p && !store.paid_by_instance()));
    let client_build = ask.class == Class::ClientBuild
        && !ask.p2p
        && ask.place.is_none()
        && ask.level == Level::Plain
        && site_clear;
    let home = if ask.p2p || ask.level == Level::EndToEnd {
        KeyHome::Envelope
    } else {
        KeyHome::Instance
    };
    let exposure = match (store.public_network(), clear_ok || client_build, ask.level) {
        (_, _, Level::EndToEnd) => Exposure::Ciphertext(KeyHome::Envelope),
        (true, true, _) => Exposure::Clear,
        (true, false, _) => Exposure::Ciphertext(home),
        (false, _, Level::Sealed) => Exposure::Ciphertext(home),
        (false, _, Level::Plain) => Exposure::Clear,
    };
    let tiers = match store {
        Store::Ipfs => site_row.and_then(|r| r.tiers),
        _ => None,
    };
    Ok(Placement {
        class: ask.class,
        size: ask.size,
        pin_remote: store == Store::Ipfs && site_row.is_some_and(|r| r.also_pin_remote),
        store,
        exposure,
        size_cap,
        tiers,
        pad: store.public_network() && matches!(exposure, Exposure::Ciphertext(_)),
    })
}

/// Checks a level's rows before they are saved: the default and the forced store are allowed, a
/// class marked clear may be clear on some allowed public store, a server row stays within the
/// site row and keeps a store the site forces, and a P2P room's register allows no instance store.
pub fn check_rows(
    rows: &[(Class, Row)],
    above: Option<&[(Class, Row)]>,
    p2p: bool,
) -> Result<(), (Class, &'static str)> {
    let mut seen = BTreeSet::new();
    for (class, r) in rows {
        if !seen.insert(*class) {
            return Err((*class, "Choose one storage rule per kind of file"));
        }
        if (r.also_pin_remote || r.tiers.is_some())
            && (!r.allowed.contains(&Store::Ipfs) || p2p || above.is_some())
        {
            return Err((
                *class,
                "Only this site can set tiers and extra pins for IPFS",
            ));
        }
        if let Some(t) = r.tiers
            && t.cold_after_days
                .is_some_and(|days| days <= t.warm_after_days)
        {
            return Err((*class, "Choose a later day for cold storage"));
        }
        if p2p && r.allowed.contains(&Store::Instance) {
            return Err((*class, "P2P servers don't use an instance's storage"));
        }
        if !r.allowed.contains(&r.default) {
            return Err((
                *class,
                "The default store must be one of the allowed stores",
            ));
        }
        if let Some(f) = r.forced
            && !r.allowed.contains(&f)
        {
            return Err((*class, "The forced store must be one of the allowed stores"));
        }
        if r.clear_when_public
            && !r
                .allowed
                .iter()
                .any(|s| s.public_network() && class.may_be_clear(*s))
        {
            return Err((*class, "This kind of file is never published in the clear"));
        }
        if let Some(above) = above {
            let Some(up) = row(above, *class) else {
                return Err((*class, "This site has no rule for this kind of file"));
            };
            if r.clear_when_public && !up.clear_when_public {
                return Err((*class, "This site keeps this kind of file encrypted"));
            }
            if !r.allowed.is_subset(&up.allowed) {
                return Err((*class, "A server can only allow stores the site allows"));
            }
            if up.forced.is_some() && r.forced.is_some() && r.forced != up.forced {
                return Err((*class, "This site sets the store for this kind of file"));
            }
            if let Some(f) = up.forced
                && !r.allowed.contains(&f)
            {
                return Err((
                    *class,
                    "This site keeps this kind of file in one store, which a server can't leave out",
                ));
            }
        }
    }
    Ok(())
}

/// The shipped site rows: files on the instance's own storage, IPFS and the
/// uploader's own node allowed, Arweave and Filecoin tiers off until the operator adds a wallet.
pub fn shipped_site(upload_max: u64) -> Site {
    let rows = CLASSES
        .iter()
        .map(|&c| {
            let mut allowed: BTreeSet<Store> =
                [Store::Instance, Store::Ipfs, Store::Own, Store::Peers].into();
            if c == Class::ClientBuild {
                allowed = [Store::Ipfs].into();
            }
            let default = if c == Class::ClientBuild {
                Store::Ipfs
            } else {
                Store::Instance
            };
            (
                c,
                Row {
                    allowed,
                    default,
                    forced: None,
                    clear_when_public: c == Class::ClientBuild,
                    tiers: None,
                    also_pin_remote: false,
                },
            )
        })
        .collect();
    Site {
        rows,
        ready: [Store::Instance, Store::Ipfs].into(),
        upload_max,
    }
}

pub fn store_name(store: Store) -> &'static str {
    match store {
        Store::Instance => "This instance's storage",
        Store::Ipfs => "IPFS",
        Store::Arweave => "Arweave",
        Store::Own => "Your own IPFS node",
        Store::Peers => "Peer to peer",
    }
}

/// User-facing text for each off state (plain ASCII, no em dashes).
pub fn text(store: Store, why: Off) -> String {
    let name = store_name(store);
    match why {
        Off::Guest => "Uploads need an account".into(),
        Off::NotSetUp(Store::Arweave) => format!("{name} is off until the site adds a wallet"),
        Off::NotSetUp(_) => format!("{name} is not set up on this site"),
        Off::Site => format!("{name} is turned off for this kind of file on this site"),
        Off::Place => format!("{name} is turned off for this kind of file in this server"),
        Off::Forced(At::Site) => "This site keeps this kind of file in one place".to_string(),
        Off::Forced(At::Place) => "This server keeps this kind of file in one place".to_string(),
        Off::NotInP2p => format!("{name} is only for P2P servers"),
        Off::NeedsInstance => format!("{name} needs an instance account"),
        Off::NeedsApp => "Needs the desktop or mobile app, or the extension".to_string(),
        Off::InstanceInP2p => "This instance's storage isn't used in P2P servers".to_string(),
    }
}

/// User-facing text for each refusal.
pub fn refusal_text(r: &Refusal) -> String {
    match r {
        Refusal::Guest => "Uploads need an account".to_string(),
        Refusal::Unavailable { store, why } => text(*store, *why),
        Refusal::Paused {
            store,
            at: At::Site,
        } => {
            format!(
                "Uploads are paused: this site keeps this kind of file on {}, which is off",
                store_name(*store)
            )
        }
        Refusal::Paused {
            store,
            at: At::Place,
        } => {
            format!(
                "Uploads are paused: this server keeps this kind of file on {}, which is off",
                store_name(*store)
            )
        }
        Refusal::NoStore => "No storage is set up for this kind of file".to_string(),
        Refusal::TooLarge { max } => format!("Too large for this instance ({} MB)", max >> 20),
    }
}
