use rchat_perms::Mask;
use rchat_perms::visitor::{PlaceOptIn, Site, caps};
use serde::Deserialize;

#[derive(Deserialize)]
struct SiteCase {
    guests: bool,
    chat: bool,
    voice: bool,
}

#[derive(Deserialize)]
struct PlaceCase {
    read: bool,
    chat: bool,
    voice: bool,
}

#[derive(Deserialize)]
struct Case {
    site: SiteCase,
    place: PlaceCase,
    signed_in: bool,
    caps: Mask,
}

#[test]
fn every_case_holds() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/visitor_cases.json");
    let cases: Vec<Case> =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read cases")).expect("cases");
    assert_eq!(cases.len(), 66);
    for (i, c) in cases.iter().enumerate() {
        let site = Site {
            guests: c.site.guests,
            chat: c.site.chat,
            voice: c.site.voice,
        };
        let place = PlaceOptIn {
            read: c.place.read,
            chat: c.place.chat,
            voice: c.place.voice,
        };
        assert_eq!(caps(site, place, c.signed_in), c.caps, "case {i}");
    }
}
