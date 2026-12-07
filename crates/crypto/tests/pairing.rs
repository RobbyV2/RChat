//! The pairing's bytes from fixed randomness, pinned in `vectors/pairing.json` so the browser
//! build is held to the same answers. `UPDATE_FIXTURES=1` rewrites the file.

use rchat_crypto::pairing::{Join, Offer, Paired, redeem_message};

const ORIGIN: &str = "https://chat.example.com";
const SLOT: &str = "Q2hhdFNsb3RGb3JUZXN0cw";

fn hx(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

fn case(scanned: bool) -> serde_json::Value {
    let offer = Offer::from_parts(&[0x11; 32], &[0x22; 32]);
    let hello = offer.hello();
    let fp = offer.fingerprint();
    let join = Join::with_parts(&hello, scanned.then_some(&fp[..]), &[0x33; 64], &[0x44; 32])
        .expect("joins");
    let reply = join.reply();
    let new = offer.answer(ORIGIN, SLOT, &reply).expect("answers");
    let reveal = new.reveal();
    let old = join.reveal(ORIGIN, SLOT, &reveal).expect("reveal");
    assert_eq!(new.digits(), old.digits());
    let (confirm_new, confirm_old) = (new.confirm(), old.confirm());
    let digits = new.digits().to_string();
    let transcript = hx(new.transcript());
    let new = new.paired(&confirm_old).expect("pairs");
    let old = old.paired(&confirm_new).expect("pairs");
    let (a, b) = (new.link_with(&[0x55; 32]), old.link_with(&[0x66; 32]));
    let (link_new, link_old) = (a.frame(), b.frame());
    let mut a = a.finish(&link_old).expect("links");
    let mut b = b.finish(&link_new).expect("links");
    let sealed = a.seal(b"first frame", false).expect("seals");
    assert_eq!(b.open(&sealed).expect("opens"), b"first frame");
    let back = b.seal(b"last frame", true).expect("seals");
    let tag = new.tag(ORIGIN, "ana");
    let redeem = new.redeem_key(ORIGIN, "ana");
    let message = redeem_message(ORIGIN, "grant-1", &tag);
    assert_eq!(
        Paired::restore(&old.export())
            .expect("restores")
            .tag(ORIGIN, "ana"),
        tag
    );
    serde_json::json!({
        "scanned": scanned,
        "hello": hx(&hello),
        "fingerprint": hx(&fp),
        "reply": hx(&reply),
        "reveal": hx(&reveal),
        "transcript": transcript,
        "digits": digits,
        "confirm_new": hx(&confirm_new),
        "confirm_old": hx(&confirm_old),
        "link_new": hx(&link_new),
        "link_old": hx(&link_old),
        "sealed_new": hx(&sealed),
        "sealed_old_last": hx(&back),
        "tag_ana": hx(&tag),
        "redeem_key_ana": hx(&redeem.verifying_key().encode()),
        "redeem_message": hx(&message),
        "secret_files": hx(&new.secret_for("files")),
    })
}

#[test]
fn the_pairing_gives_the_pinned_bytes() {
    let got = serde_json::json!({
        "origin": ORIGIN,
        "slot": SLOT,
        "offer_seed": hx(&[0x11; 32]),
        "new_nonce": hx(&[0x22; 32]),
        "encapsulation": hx(&[0x33; 64]),
        "old_nonce": hx(&[0x44; 32]),
        "link_new_nonce": hx(&[0x55; 32]),
        "link_old_nonce": hx(&[0x66; 32]),
        "account": "ana",
        "grant": "grant-1",
        "cases": [case(true), case(false)],
    });
    let path = format!("{}/tests/vectors/pairing.json", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        let text = serde_json::to_string_pretty(&got).expect("json") + "\n";
        std::fs::write(&path, text).expect("writes the vectors");
    }
    let text =
        std::fs::read_to_string(&path).expect("run UPDATE_FIXTURES=1 cargo test -p rchat-crypto");
    let want: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(got, want);
}
