use super::{expiry, hooks, links, mentions, polls};
use serde::Deserialize;

#[derive(Deserialize)]
struct Cases {
    polls: Vec<Poll>,
    mentions: Vec<Mention>,
    groups: GroupCases,
    links: Vec<Link>,
    expiry: Vec<Expiry>,
}

#[derive(Deserialize)]
struct Poll {
    options: Vec<i64>,
    ballots: Vec<Vec<i64>>,
    rounds: Vec<polls::RunoffRound>,
    winner: Option<i64>,
}

#[derive(Deserialize)]
struct Mention {
    text: String,
    masked: String,
    candidates: Vec<String>,
}

#[derive(Deserialize)]
struct GroupCases {
    roles: Vec<mentions::NamedRole<String>>,
    cases: Vec<GroupCase>,
}

#[derive(Deserialize)]
struct GroupCase {
    text: String,
    mass: bool,
    any_role: bool,
    max: usize,
    online: bool,
    mine: Vec<String>,
    groups: mentions::Groups<String>,
    addresses: Vec<rchat_notify::GroupKind>,
}

#[derive(Deserialize)]
struct Link {
    text: String,
    shown: Vec<String>,
    hidden: Vec<String>,
}

#[derive(Deserialize)]
struct Expiry {
    stored: Option<i64>,
    cap_days: i64,
    uploaded_at: i64,
    choice: expiry::UploadExpiry,
    ttl: Option<i64>,
    lifetime: Option<i64>,
    deadline: Option<i64>,
    extended: bool,
}

fn cases() -> Cases {
    serde_json::from_str(include_str!("../../../assets/content_cases.json")).expect("content cases")
}

#[test]
fn ranked_choices_match_the_hosted_rounds() {
    for poll in cases().polls {
        let result = polls::instant_runoff(&poll.options, &poll.ballots);
        assert_eq!(result, (poll.rounds, poll.winner));
    }
}

#[test]
fn mentions_match_hosted_word_and_code_boundaries() {
    for case in cases().mentions {
        assert_eq!(
            mentions::mask_code(&case.text),
            case.masked,
            "{}",
            case.text
        );
        assert_eq!(
            mentions::candidates(&case.text),
            case.candidates,
            "{}",
            case.text
        );
    }
}

#[test]
fn group_targets_and_current_members_match_the_shared_cases() {
    let table = cases().groups;
    for case in table.cases {
        let selected = mentions::select(
            &mentions::candidates(&case.text),
            case.mass,
            case.any_role,
            table.roles.iter().cloned(),
            case.max,
        );
        assert_eq!(selected, case.groups, "{}", case.text);
        assert_eq!(
            mentions::addresses(&selected, case.online, &case.mine),
            case.addresses,
            "{}",
            case.text
        );
    }
}

#[test]
fn previews_match_hosted_urls_and_spoilers() {
    for case in cases().links {
        let urls = links::preview_links(&case.text, links::MAX_URLS, links::normalize);
        assert_eq!(urls.shown, case.shown, "{}", case.text);
        assert_eq!(urls.hidden, case.hidden, "{}", case.text);
    }
}

#[test]
fn file_deadlines_match_the_hosted_policy() {
    for case in cases().expiry {
        let choice = expiry::UploadExpiry::from_stored(case.stored);
        assert_eq!(choice, case.choice);
        assert_eq!(choice.stored(), case.stored);
        assert_eq!(choice.ttl(case.cap_days), case.ttl);
        assert_eq!(choice.lifetime(case.cap_days), case.lifetime);
        assert_eq!(expiry::deadline(case.uploaded_at, case.ttl), case.deadline);
        assert_eq!(expiry::extends(case.ttl), case.extended);
    }
}

#[test]
fn webhook_keys_distinguish_users_from_hooks() {
    assert_eq!(hooks::hook_of(&hooks::author_key(123)), Some(123));
    assert_eq!(hooks::hook_of("123"), None);
    assert_eq!(hooks::hook_of("@webhook:apple"), None);
}

#[test]
fn links_past_the_length_limit_get_no_preview() {
    let link = |len: usize| format!("https://x.example/{}", "a".repeat(len - 18));
    assert_eq!(
        links::normalize(&link(links::URL_MAX)).map(|u| u.len()),
        Some(links::URL_MAX)
    );
    assert_eq!(links::normalize(&link(links::URL_MAX + 1)), None);
    assert_eq!(links::normalize(&link(650_000)), None);
    let escaped = format!("https://x.example/{}x", "\u{e9}".repeat(600));
    assert!(escaped.len() <= links::URL_MAX);
    assert_eq!(
        links::normalize(&escaped),
        None,
        "a link that grows past the limit once cleaned"
    );
    let content = format!("{} https://ok.example/", link(5_000));
    assert_eq!(
        links::preview_links(&content, links::MAX_URLS, links::normalize).shown,
        vec!["https://ok.example/".to_string()]
    );
}
