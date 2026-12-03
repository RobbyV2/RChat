//! The MLS steps a group takes, timed at 2, 50, 500 and 5,000 leaves, with the sizes of what
//! travels and the load average next to the numbers.
//!
//! `cargo bench -p rchat-e2ee --bench mls -- [run | batch | fixtures <dir>] [--sizes 2,50,500,5000]
//! [--json <file>]`
//!
//! `run` times every step once per size. `batch` times Add commits of 1, 10 and 50 path-less
//! Adds and Remove commits of 1, 10, 50 and 100 at the largest size. `fixtures` writes, per size,
//! the groups and messages `scripts/load/e2ee/steps.ts` replays in bun and in Chromium.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use rchat_e2ee::Error;
use rchat_e2ee::client::{CommitOut, Device, Gid, Incoming};
use rchat_e2ee::codec::{Audience, Identity, Kind, RChatGroup, hex};
use rchat_e2ee::ds::{DsSigner, Proposed, View, trim_welcome};
use rchat_e2ee::envelope::{self, Aad, Envelope, Row};
use rchat_e2ee::notice::Pad;
use serde_json::{Map, Value, json};

const DAYS: u32 = 56;
const GID: Gid = [5; 16];
const DS_SECRET: [u8; 32] = [7; 32];
const ENVELOPE_ROUNDS: usize = 1_000;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn round(ms: f64) -> f64 {
    (ms * 1e3).round() / 1e3
}

fn ms(start: Instant) -> f64 {
    round(start.elapsed().as_secs_f64() * 1e3)
}

fn identity(name: &str, n: usize) -> Identity {
    Identity {
        kind: Kind::Device,
        username: name.to_string(),
        device_id: format!("{n:032x}"),
    }
}

fn binding() -> RChatGroup {
    RChatGroup {
        instance: "chat.example".to_string(),
        audience: Audience::Everyone,
        space_id: [9; 16],
        generation: 1,
        compliance: false,
        public: false,
        compliance_key: Vec::new(),
    }
}

fn package(name: &str, n: usize) -> Result<Vec<u8>, Error> {
    Device::new(identity(name, n), None)?
        .key_packages(1, false, now(), DAYS)?
        .pop()
        .ok_or(Error::KeyPackage)
}

/// A device as it was saved: enough to make it again for each step.
struct Saved {
    identity: Identity,
    secret: [u8; 32],
    group: Vec<u8>,
}

impl Saved {
    fn of(d: &Device) -> Result<Saved, Error> {
        Ok(Saved {
            identity: d.identity().clone(),
            secret: d.signer_secret(),
            group: d.export_group(&GID)?,
        })
    }

    fn device(&self) -> Result<Device, Error> {
        let mut d = Device::new(self.identity.clone(), Some(self.secret))?;
        d.import_group(&self.group)?;
        Ok(d)
    }
}

/// A group of `n` leaves just after its creation commit: the creator at leaf 0, a member that
/// joined by Welcome at leaf 1, and the delivery service's view.
struct World {
    n: usize,
    ds: DsSigner,
    creator: Saved,
    member: Saved,
    view: Vec<u8>,
    group_info: Vec<u8>,
    tree: Vec<u8>,
    /// The member before it joined: its KeyPackage secrets, its Welcome and the tree it joined with.
    packages: Vec<u8>,
    welcome: Vec<u8>,
}

fn add_only(made: &CommitOut) -> bool {
    let s = &made.staged;
    s.removed.is_empty() && s.removes_by_value.is_empty() && !s.path
}

fn build(n: usize, out: &mut Map<String, Value>) -> Result<World, Error> {
    let ds = DsSigner::from_secret(&DS_SECRET);
    let mut creator = Device::new(identity("alice", 0), None)?;
    let (gi, tree) = creator.create_group(GID, &binding(), &ds.public())?;
    let (mut view, _) = View::from_created(&gi, &tree)?;
    let mut member = Device::new(identity("bob", 1), None)?;
    let t = Instant::now();
    let mut kps = vec![member.key_packages(1, false, now(), DAYS)?.remove(0)];
    for i in 2..n {
        kps.push(package("carol", i)?);
    }
    out.insert(
        "keypackage_ms".into(),
        json!(round(ms(t) / kps.len() as f64)),
    );
    out.insert("keypackage_bytes".into(), json!(kps[0].len()));
    let packages = member.export_packages();
    let t = Instant::now();
    let mut member_ref = Vec::new();
    let proposals = kps
        .iter()
        .map(|kp| {
            let (p, kp_ref) = view.add_proposal(kp, &ds)?;
            view.store_proposal(&p.message)?;
            if member_ref.is_empty() {
                member_ref = kp_ref;
            }
            Ok(p)
        })
        .collect::<Result<Vec<Proposed>, Error>>()?;
    out.insert("ds_add_proposals_ms".into(), json!(ms(t)));
    let t = Instant::now();
    let refs = proposals
        .iter()
        .map(|p| match creator.stage(&GID, &p.message)? {
            Incoming::Proposal { r#ref } => Ok(r#ref),
            Incoming::Commit(_) => Err(Error::Message),
        })
        .collect::<Result<Vec<_>, Error>>()?;
    out.insert("create_stage_ms".into(), json!(ms(t)));
    let t = Instant::now();
    let made = creator.commit_refs(&GID, &refs, false)?;
    out.insert("create_commit_ms".into(), json!(ms(t)));
    out.insert("create_commit_bytes".into(), json!(made.commit.len()));
    let t = Instant::now();
    let checked = view.check_commit(&made.commit)?;
    view.check_group_info(&made.group_info, &checked)?;
    view.merge(checked)?;
    out.insert("ds_create_merge_ms".into(), json!(ms(t)));
    creator.confirm(&GID)?;
    let all = made.welcome.clone().ok_or(Error::Message)?;
    let t = Instant::now();
    let parts = trim_welcome(&all)?;
    out.insert("ds_trim_welcome_ms".into(), json!(ms(t)));
    let welcome = parts
        .into_iter()
        .find(|p| p.key_package == member_ref)
        .ok_or(Error::Message)?
        .welcome;
    let tree = view.tree()?;
    out.insert("welcome_all_bytes".into(), json!(all.len()));
    out.insert("welcome_one_bytes".into(), json!(welcome.len()));
    out.insert("tree_bytes".into(), json!(tree.len()));
    out.insert("group_info_bytes".into(), json!(made.group_info.len()));
    let t = Instant::now();
    member.join_welcome(&welcome, &tree)?;
    out.insert("join_welcome_ms".into(), json!(ms(t)));
    let saved = view.save();
    out.insert("ds_state_bytes".into(), json!(saved.len()));
    let creator = Saved::of(&creator)?;
    out.insert("member_state_bytes".into(), json!(creator.group.len()));
    Ok(World {
        n,
        ds,
        member: Saved::of(&member)?,
        creator,
        view: saved,
        group_info: made.group_info,
        tree,
        packages,
        welcome,
    })
}

/// What a commit of the creator's costs: its build (with staging the proposals), the delivery
/// service's checks, and a member's processing.
enum Change {
    Adds(usize),
    Removes(usize),
    SelfUpdate,
}

fn commit_step(w: &World, change: Change, path: bool) -> Result<Value, Error> {
    let mut a = w.creator.device()?;
    let mut b = w.member.device()?;
    let mut view = View::load(&w.view)?;
    let proposals = match change {
        Change::Adds(k) => (0..k)
            .map(|i| Ok(view.add_proposal(&package("dave", w.n + i)?, &w.ds)?.0))
            .collect::<Result<Vec<_>, Error>>()?,
        Change::Removes(k) => (2..2 + k as u32)
            .map(|leaf| view.remove_proposal(leaf, &w.ds))
            .collect::<Result<Vec<_>, Error>>()?,
        Change::SelfUpdate => Vec::new(),
    };
    for p in &proposals {
        view.store_proposal(&p.message)?;
    }
    let t = Instant::now();
    let refs = proposals
        .iter()
        .map(|p| match a.stage(&GID, &p.message)? {
            Incoming::Proposal { r#ref } => Ok(r#ref),
            Incoming::Commit(_) => Err(Error::Message),
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let made = a.commit_refs(&GID, &refs, path)?;
    let build = ms(t);
    let t = Instant::now();
    let checked = view.check_commit(&made.commit)?;
    view.check_group_info(&made.group_info, &checked)?;
    view.merge(checked)?;
    let ds = ms(t);
    let t = Instant::now();
    for p in &proposals {
        b.stage(&GID, &p.message)?;
    }
    b.stage(&GID, &made.commit)?;
    b.merge(&GID)?;
    let process = ms(t);
    a.confirm(&GID)?;
    Ok(json!({
        "build_ms": build,
        "ds_ms": ds,
        "process_ms": process,
        "commit_bytes": made.commit.len(),
        "proposal_bytes": proposals.first().map(|p| p.message.len()),
        "welcome_bytes": made.welcome.as_ref().map(Vec::len),
        "add_only_without_remove": add_only(&made),
    }))
}

/// A device joining by its own commit (a resync), into the group as it was made (`filled`
/// false) or after the creator's self-update filled the creator's path in the tree.
fn external_step(w: &World, filled: bool) -> Result<Value, Error> {
    let mut b = w.member.device()?;
    let mut view = View::load(&w.view)?;
    let (group_info, tree) = if filled {
        let mut a = w.creator.device()?;
        let made = a.self_update(&GID, &[])?;
        let checked = view.check_commit(&made.commit)?;
        view.merge(checked)?;
        b.stage(&GID, &made.commit)?;
        b.merge(&GID)?;
        (made.group_info, view.tree()?)
    } else {
        (w.group_info.clone(), w.tree.clone())
    };
    let mut x = Device::new(identity("erin", 1 << 40), None)?;
    let t = Instant::now();
    let made = x.external_join(&group_info, &tree)?;
    let build = ms(t);
    let t = Instant::now();
    let checked = view.check_commit(&made.commit)?;
    view.check_group_info(&made.group_info, &checked)?;
    view.merge(checked)?;
    let ds = ms(t);
    let t = Instant::now();
    b.stage(&GID, &made.commit)?;
    b.merge(&GID)?;
    let process = ms(t);
    x.confirm(&GID)?;
    Ok(json!({
        "build_ms": build,
        "ds_ms": ds,
        "process_ms": process,
        "commit_bytes": made.commit.len(),
    }))
}

/// A device added at one epoch that opens its Welcome only after the group moved on: it joins
/// with the tree of its Welcome's epoch and catches up by the commits since, with no resync.
fn late_welcome(w: &World) -> Result<Value, Error> {
    let mut a = w.creator.device()?;
    let mut view = View::load(&w.view)?;
    let mut late = Device::new(identity("frank", 1 << 41), None)?;
    let kp = late.key_packages(1, false, now(), DAYS)?.remove(0);
    let (p, _) = view.add_proposal(&kp, &w.ds)?;
    view.store_proposal(&p.message)?;
    let Incoming::Proposal { r#ref } = a.stage(&GID, &p.message)? else {
        return Err(Error::Message);
    };
    let made = a.commit_refs(&GID, &[r#ref], false)?;
    let checked = view.check_commit(&made.commit)?;
    view.merge(checked)?;
    a.confirm(&GID)?;
    let checkpoint = view.tree()?;
    let welcome = trim_welcome(&made.welcome.ok_or(Error::Message)?)?
        .pop()
        .ok_or(Error::Message)?
        .welcome;
    let mut later = Vec::new();
    for _ in 0..3 {
        let m = a.self_update(&GID, &[])?;
        let checked = view.check_commit(&m.commit)?;
        view.merge(checked)?;
        a.confirm(&GID)?;
        later.push(m.commit);
    }
    let t = Instant::now();
    late.join_welcome(&welcome, &checkpoint)?;
    for c in &later {
        late.stage(&GID, c)?;
        late.merge(&GID)?;
    }
    Ok(json!({
        "catch_up_ms": ms(t),
        "joins": late.exports(&GID)? == a.exports(&GID)?,
    }))
}

fn ds_loads(w: &World) -> Result<Value, Error> {
    let t = Instant::now();
    View::from_group_info(&w.group_info, &w.tree)?;
    let from_info = ms(t);
    let t = Instant::now();
    View::load(&w.view)?;
    Ok(json!({ "from_group_info_ms": from_info, "from_storage_ms": ms(t) }))
}

fn envelope_step(w: &World) -> Result<Value, Error> {
    let a = w.creator.device()?;
    let exports = a.exports(&GID)?;
    let key = envelope::content_key(&envelope::scope_secret(&exports.content, "d:1")?, 0);
    let aad = Aad {
        group_id: &GID,
        epoch: exports.epoch,
        sender_leaf: 0,
        timer: 0,
        window: 0,
        row: Row::Message,
        scope: "d:1",
        thread_root: 0,
        target: 0,
    }
    .encode();
    let inner = vec![b'x'; 1_024];
    let public = VerifyingKey::from_bytes(&a.signature_pub()?).map_err(|_| Error::Identity)?;
    let t = Instant::now();
    let mut sealed = Vec::new();
    for i in 0..ENVELOPE_ROUNDS {
        let sig = a.sign(&envelope::sig_input(&aad, &inner))?;
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(&(i as u64).to_be_bytes());
        sealed = envelope::seal(&key, nonce, &aad, &inner, &sig, Pad::Standard)?;
    }
    let seal = round(ms(t) / ENVELOPE_ROUNDS as f64);
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&(ENVELOPE_ROUNDS as u64 - 1).to_be_bytes());
    let t = Instant::now();
    for _ in 0..ENVELOPE_ROUNDS {
        let (opened, sig) = envelope::open(&key, &nonce, &aad, &sealed)?;
        public
            .verify(
                &envelope::sig_input(&aad, &opened),
                &Signature::from_bytes(&sig),
            )
            .map_err(|_| Error::Decrypt)?;
    }
    let open = round(ms(t) / ENVELOPE_ROUNDS as f64);
    let bytes = Envelope {
        group_id: GID.to_vec(),
        epoch: exports.epoch,
        sender_leaf: 0,
        timer: 0,
        window: 0,
        nonce,
        ciphertext: sealed,
    }
    .encode()
    .len();
    Ok(json!({ "seal_ms": seal, "open_ms": open, "bytes": bytes }))
}

fn run(n: usize) -> Result<Value, Error> {
    let mut out = Map::new();
    out.insert("load_before".into(), json!(load()));
    let w = build(n, &mut out)?;
    out.insert(
        "add_one_path".into(),
        commit_step(&w, Change::Adds(1), true)?,
    );
    out.insert("add_one".into(), commit_step(&w, Change::Adds(1), false)?);
    out.insert("add_ten".into(), commit_step(&w, Change::Adds(10), false)?);
    if n >= 3 {
        out.insert(
            "remove_one".into(),
            commit_step(&w, Change::Removes(1), true)?,
        );
    }
    if n >= 12 {
        out.insert(
            "remove_ten".into(),
            commit_step(&w, Change::Removes(10), true)?,
        );
    }
    out.insert(
        "self_update".into(),
        commit_step(&w, Change::SelfUpdate, true)?,
    );
    out.insert("external".into(), external_step(&w, false)?);
    out.insert("external_filled".into(), external_step(&w, true)?);
    out.insert("late_welcome".into(), late_welcome(&w)?);
    out.insert("ds_load".into(), ds_loads(&w)?);
    out.insert("envelope".into(), envelope_step(&w)?);
    out.insert("load_after".into(), json!(load()));
    Ok(Value::Object(out))
}

fn batch(n: usize) -> Result<Value, Error> {
    let mut out = Map::new();
    out.insert("load_before".into(), json!(load()));
    let w = build(n, &mut Map::new())?;
    for k in [1, 10, 50] {
        out.insert(
            format!("adds_{k}"),
            commit_step(&w, Change::Adds(k), false)?,
        );
    }
    for k in [1, 10, 50, 100] {
        if 2 + k <= n {
            out.insert(
                format!("removes_{k}"),
                commit_step(&w, Change::Removes(k), true)?,
            );
        }
    }
    out.insert("load_after".into(), json!(load()));
    Ok(Value::Object(out))
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(dir.join(name), bytes)
}

fn saved(s: &Saved) -> Value {
    json!({
        "username": s.identity.username,
        "device_id": s.identity.device_id,
        "secret": hex(&s.secret),
    })
}

fn fixtures(n: usize, root: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    let w = build(n, &mut Map::new())?;
    let dir = root.join(n.to_string());
    std::fs::create_dir_all(&dir)?;
    let view = View::load(&w.view)?;
    let adds = (0..10)
        .map(|i| {
            Ok(view
                .add_proposal(&package("dave", n + i)?, &w.ds)?
                .0
                .message)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for (i, msg) in adds.iter().enumerate() {
        write(&dir, &format!("add_{i}.bin"), msg)?;
    }
    if n >= 3 {
        write(&dir, "remove.bin", &view.remove_proposal(2, &w.ds)?.message)?;
    }
    write(&dir, "creator.bin", &w.creator.group)?;
    write(&dir, "member.bin", &w.member.group)?;
    write(&dir, "packages.bin", &w.packages)?;
    write(&dir, "welcome.bin", &w.welcome)?;
    write(&dir, "tree.bin", &w.tree)?;
    write(&dir, "group_info.bin", &w.group_info)?;
    let manifest = json!({
        "n": n,
        "gid": hex(&GID),
        "creator": saved(&w.creator),
        "member": saved(&w.member),
        "adds": adds.len(),
        "remove": n >= 3,
    });
    write(&dir, "manifest.json", manifest.to_string().as_bytes())?;
    Ok(manifest)
}

fn table(results: &[(usize, Value)]) {
    let rows: &[(&str, &str)] = &[
        ("keypackage, make", "/keypackage_ms"),
        ("create with N-1 members: stage", "/create_stage_ms"),
        ("create with N-1 members: commit", "/create_commit_ms"),
        ("join from Welcome", "/join_welcome_ms"),
        ("add one with path, build", "/add_one_path/build_ms"),
        ("add one without path, build", "/add_one/build_ms"),
        ("add ten without path, build", "/add_ten/build_ms"),
        ("add ten without path, process", "/add_ten/process_ms"),
        ("remove one, build", "/remove_one/build_ms"),
        ("remove one, process", "/remove_one/process_ms"),
        ("remove ten, build", "/remove_ten/build_ms"),
        ("self-update, build", "/self_update/build_ms"),
        ("self-update, process", "/self_update/process_ms"),
        ("external commit, build", "/external/build_ms"),
        ("external commit, process", "/external/process_ms"),
        (
            "DS: load from GroupInfo and tree",
            "/ds_load/from_group_info_ms",
        ),
        ("DS: load from storage", "/ds_load/from_storage_ms"),
        ("DS: validate and merge a self-update", "/self_update/ds_ms"),
        ("envelope 1 KiB, seal and sign", "/envelope/seal_ms"),
        ("envelope 1 KiB, open and verify", "/envelope/open_ms"),
        ("bytes: path commit", "/self_update/commit_bytes"),
        ("bytes: add ten without path", "/add_ten/commit_bytes"),
        ("bytes: external commit", "/external/commit_bytes"),
        (
            "bytes: external commit, filled path",
            "/external_filled/commit_bytes",
        ),
        ("bytes: tree", "/tree_bytes"),
        ("bytes: Welcome for one", "/welcome_one_bytes"),
        ("bytes: member state", "/member_state_bytes"),
        ("bytes: DS state", "/ds_state_bytes"),
    ];
    let head: Vec<String> = results.iter().map(|(n, _)| n.to_string()).collect();
    println!("{:<40} {}", "ms or bytes at leaves", head.join(" / "));
    for (label, at) in rows {
        let cells: Vec<String> = results
            .iter()
            .map(|(_, v)| v.pointer(at).map_or("-".to_string(), Value::to_string))
            .collect();
        println!("{label:<40} {}", cells.join(" / "));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).filter(|a| a != "--bench");
    let mut mode = "run".to_string();
    let mut dir: Option<PathBuf> = None;
    let mut sizes = vec![2, 50, 500, 5_000];
    let mut json_out: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sizes" => {
                sizes = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()?;
            }
            "--json" => json_out = args.next().map(PathBuf::from),
            "fixtures" => {
                mode = arg;
                dir = args.next().map(PathBuf::from);
            }
            "run" | "batch" => mode = arg,
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    if sizes.iter().any(|n| *n < 2) {
        return Err("sizes start at 2".into());
    }
    let mut results = Vec::new();
    for n in sizes {
        let value = match mode.as_str() {
            "batch" => batch(n)?,
            "fixtures" => fixtures(n, dir.as_deref().ok_or("fixtures needs a directory")?)?,
            _ => run(n)?,
        };
        eprintln!("{n} leaves done, load {}", load());
        results.push((n, value));
    }
    if mode == "run" {
        table(&results);
    }
    let all = json!({
        "mode": mode,
        "threads": std::thread::available_parallelism().map(usize::from).unwrap_or(1),
        "results": results.iter().map(|(n, v)| (n.to_string(), v.clone())).collect::<Map<_, _>>(),
    });
    match json_out {
        Some(path) => std::fs::write(path, all.to_string())?,
        None if mode != "run" => println!("{all}"),
        None => {}
    }
    Ok(())
}
