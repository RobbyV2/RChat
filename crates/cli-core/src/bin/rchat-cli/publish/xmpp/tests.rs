use super::*;
use std::future::ready;

const SENDER: &str = "alex@example.org";
const PASSWORD: &str = "test-only password";
const RECIPIENT: &str = "sam@example.net/phone & 'tablet'";
const POST: &str = "Hello 👋\n<message/> & \"quotes\"\r\nhttps://chat.example/post";

fn body(payload: &str) -> String {
    format!("<body xmlns='{BOSH}'>{payload}</body>")
}

fn replies() -> Vec<String> {
    vec![
        format!(
            "<body xmlns='{BOSH}' sid='a&amp;b&apos;c' secure='true'>
              <s:features xmlns:s='{STREAM}'><mechanisms xmlns='{SASL}'>
                <mechanism>SCRAM-SHA-256</mechanism><mechanism>PLAIN</mechanism>
              </mechanisms></s:features>
            </body>"
        ),
        body(&format!("<success xmlns='{SASL}'/>")),
        body(&format!(
            "<stream:features xmlns:stream='{STREAM}'><bind xmlns='{BIND}'/>
             <session xmlns='{SESSION}'><optional/></session></stream:features>"
        )),
        body(&format!(
            "<iq xmlns='{CLIENT}' type='result' id='bind'><bind xmlns='{BIND}'>
             <jid>alex@example.org/assigned</jid></bind></iq>"
        )),
        body(""),
        format!("<body xmlns='{BOSH}' type='terminate'/>"),
    ]
}

async fn simulate(replies: Vec<String>) -> (Reply<()>, Vec<String>) {
    let mut requests = Vec::new();
    let mut responses = replies.into_iter();
    let result = publish(SENDER, PASSWORD, RECIPIENT, POST, |data| {
        requests.push(data);
        ready(responses.next().ok_or(TRANSPORT))
    })
    .await;
    (result, requests)
}

#[tokio::test]
async fn authenticates_binds_sends_one_escaped_chat_and_closes() {
    let (outcome, sent) = simulate(replies()).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(sent.len(), 6);
    let docs: Vec<_> = sent.iter().map(|s| Document::parse(s).unwrap()).collect();
    let frames: Vec<_> = docs.iter().map(Document::root_element).collect();
    let mut previous = 0;
    for (i, frame) in frames.iter().copied().enumerate() {
        assert!(frame.has_tag_name((BOSH, "body")));
        let rid = attr(frame, "rid").unwrap().parse::<u64>().unwrap();
        assert!(rid < (1 << 53));
        if i == 0 {
            assert_eq!(attr(frame, "to"), Some("example.org"));
            assert_eq!(frame.attribute((XBOSH, "version")), Some("1.0"));
            assert_eq!(attr(frame, "sid"), None);
            assert!(!frame.has_children());
        } else {
            assert_eq!(rid, previous + 1);
            assert_eq!(attr(frame, "sid"), Some("a&b'c"));
        }
        previous = rid;
    }
    let auth = child(frames[1], SASL, "auth").unwrap();
    assert_eq!(attr(auth, "mechanism"), Some("PLAIN"));
    assert_eq!(
        STANDARD.decode(text(auth).unwrap()).unwrap(),
        b"\0alex\0test-only password"
    );
    assert_eq!(frames[2].attribute((XBOSH, "restart")), Some("true"));
    let bind = child(frames[3], CLIENT, "iq").unwrap();
    assert_eq!(attr(bind, "type"), Some("set"));
    assert!(child(bind, BIND, "bind").is_some());
    let message = child(frames[4], CLIENT, "message").unwrap();
    assert_eq!(attr(message, "type"), Some("chat"));
    assert_eq!(attr(message, "to"), Some(RECIPIENT));
    assert_eq!(text(child(message, CLIENT, "body").unwrap()), Some(POST));
    assert_eq!(frames[4].children().count(), 1);
    assert_eq!(attr(frames[5], "type"), Some("terminate"));
    assert!(!frames[5].has_children());
}

#[tokio::test]
async fn polls_without_replaying_auth_and_establishes_a_required_session() {
    let mut responses = replies();
    responses[2] = responses[2].replace("<optional/>", "");
    responses.insert(
        4,
        body(&format!(
            "<iq xmlns='{CLIENT}' id='session' type='result'/>"
        )),
    );
    responses.insert(1, body(""));
    let (outcome, sent) = simulate(responses).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(sent.len(), 8);
    let poll = Document::parse(&sent[2]).unwrap();
    assert!(!poll.root_element().has_children());
    let start = Document::parse(&sent[5]).unwrap();
    let iq = child(start.root_element(), CLIENT, "iq").unwrap();
    assert!(child(iq, SESSION, "session").is_some());
}

#[tokio::test]
async fn refuses_to_disclose_credentials_without_a_trusted_plain_offer() {
    let offer = &replies()[0];
    for bad in [
        offer.replace("PLAIN", "ANONYMOUS"),
        offer.replace(SASL, "urn:unrelated"),
        offer.replace(STREAM, "urn:unrelated"),
        offer.replace("secure='true'", "secure='false'"),
        offer.replace("sid=", "xmlns:p='urn:other' p:sid="),
        offer.replace(BOSH, "urn:unrelated"),
        format!("<!DOCTYPE body [<!ENTITY test 'data'>]>{offer}"),
        "<body".to_owned(),
    ] {
        let (result, sent) = simulate(vec![bad]).await;
        assert!(result.is_err());
        assert_eq!(sent.len(), 1);
    }
}

#[tokio::test]
async fn rejects_wrong_session_and_binding_before_sending_any_message() {
    let good = replies();
    for (i, bad) in [
        (
            1,
            body(&format!(
                "<failure xmlns='{SASL}'><text>secret data</text></failure>"
            )),
        ),
        (1, good[1].replace("<body ", "<body sid='different' ")),
        (2, good[2].replace(BIND, "urn:wrong")),
        (3, good[3].replace("alex@", "eve@")),
        (3, good[3].replace("id='bind'", "id='other'")),
        (3, good[3].replace("/assigned", "")),
        (3, good[3].replace("result", "error")),
    ] {
        let mut responses = replies();
        responses[i] = bad;
        let (result, sent) = simulate(responses).await;
        assert!(!result.unwrap_err().contains("secret data"));
        assert_eq!(sent.len(), i + 1);
    }
}

#[tokio::test]
async fn does_not_retry_a_message_after_a_transport_or_stanza_failure() {
    let (result, requests) = simulate(replies()[..4].to_vec()).await;
    assert_eq!(result, Err(UNCERTAIN));
    assert_eq!(requests.len(), 5);
    let error = format!("<message xmlns='{CLIENT}' type='error'/>");
    for (i, bad) in [
        (4, body(&error)),
        (4, body("<error/>")),
        (4, body("<message xmlns='urn:other'/>")),
        (
            5,
            format!("<body xmlns='{BOSH}' type='terminate'>{error}</body>"),
        ),
    ] {
        let mut responses = replies();
        responses[i] = bad;
        let (result, requests) = simulate(responses).await;
        assert_eq!(result, Err(UNCERTAIN));
        assert_eq!(requests.len(), i + 1);
    }
}

#[tokio::test]
async fn a_missing_result_only_triggers_bounded_empty_polls() {
    let (outcome, sent) = simulate(vec![replies()[0].clone(), body(""), body(""), body("")]).await;
    assert!(outcome.is_err());
    assert_eq!(sent.len(), 4);
    for poll in &sent[2..] {
        let doc = Document::parse(poll).unwrap();
        assert!(!doc.root_element().has_children());
    }
}

#[tokio::test]
async fn stops_before_sending_for_invalid_settings_or_xml_text() {
    for bad in [
        "",
        "example.org",
        "@domain",
        "a@-host",
        "a@b/c",
        "a@b@c",
        "a @b",
        "a@d:123",
    ] {
        assert!(validate(bad, RECIPIENT).is_err());
    }
    for bad in ["a@b/", "a@b/\0", "x@a..b"] {
        assert!(validate(SENDER, bad).is_err());
    }
    for (password, post) in [("", POST), ("fake\0id", POST), (PASSWORD, "x\u{1f}")] {
        assert!(
            publish(
                SENDER,
                password,
                RECIPIENT,
                post,
                |_| -> std::future::Ready<Reply<String>> { panic!("Unexpected POST") }
            )
            .await
            .is_err()
        );
    }
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let plain = Url::parse("http://127.0.0.1/http-bind").unwrap();
    assert_eq!(
        send(&http, &plain, SENDER, PASSWORD, RECIPIENT, POST).await,
        Err(TRANSPORT)
    );
}
