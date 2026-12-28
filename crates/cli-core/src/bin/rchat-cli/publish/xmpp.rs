//! One XMPP chat stanza over a fresh HTTPS BOSH session (XEP-0124, XEP-0206).
//! No presence, inbox processing, discovery, or alternate authentication.
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, StatusCode,
    header::{CACHE_CONTROL, CONTENT_RANGE, CONTENT_TYPE},
};
use roxmltree::{Document, Node, ParsingOptions};
use url::Url;
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "xmpp/tests.rs"]
mod tests;

const BOSH: &str = "http://jabber.org/protocol/httpbind";
const XBOSH: &str = "urn:xmpp:xbosh";
const STREAM: &str = "http://etherx.jabber.org/streams";
const SASL: &str = "urn:ietf:params:xml:ns:xmpp-sasl";
const BIND: &str = "urn:ietf:params:xml:ns:xmpp-bind";
const SESSION: &str = "urn:ietf:params:xml:ns:xmpp-session";
const CLIENT: &str = "jabber:client";
const INVALID: &str = "Invalid XMPP BOSH response.";
const TRANSPORT: &str = "The XMPP BOSH endpoint did not respond directly over HTTPS.";
const LOGIN: &str = "XMPP sign-in failed. Check the account and its SASL PLAIN support.";
const RESOURCE: &str = "XMPP did not bind a resource for the configured sender.";
const UNCERTAIN: &str = "XMPP delivery is unconfirmed. Check before sending again.";
const MAX_REPLY: usize = 128 * 1024;

type Reply<T> = Result<T, &'static str>;

fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

fn escape(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => result.push_str("&amp;"),
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            '\'' => result.push_str("&apos;"),
            '"' => result.push_str("&quot;"),
            '\r' => result.push_str("&#13;"),
            _ => result.push(c),
        }
    }
    result
}

fn bare(jid: &str) -> Option<(&str, &str)> {
    let (local, domain) = jid.split_once('@')?;
    if !(1..=1023).contains(&local.len())
        || local
            .chars()
            .any(|c| !xml_char(c) || c.is_control() || c.is_whitespace() || "\"&'/:<>@".contains(c))
        || domain.len() > 253
        || domain.split('.').any(|label| {
            !(1..=63).contains(&label.len())
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some((local, domain))
}

fn resource(part: &str) -> bool {
    (1..=1023).contains(&part.len())
        && !part.trim().is_empty()
        && part.chars().all(|c| xml_char(c) && !c.is_control())
}

pub(super) fn validate(sender: &str, recipient: &str) -> Result<(), &'static str> {
    if bare(sender).is_none() {
        return Err("Choose a bare XMPP sender address such as alex@example.org.");
    }
    let (address, valid) = recipient
        .split_once('/')
        .map_or((recipient, true), |(jid, part)| (jid, resource(part)));
    if !valid || bare(address).is_none() {
        return Err("Choose an XMPP recipient address with an optional resource.");
    }
    Ok(())
}

// A local-name lookup alone also matches attributes in unrelated namespaces.
fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace().is_none() && a.name() == name)
        .map(|a| a.value())
}

fn child<'a, 'i>(parent: Node<'a, 'i>, ns: &str, name: &str) -> Option<Node<'a, 'i>> {
    let mut matches = parent.children().filter(|n| n.has_tag_name((ns, name)));
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

fn text<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let first = node.first_child()?;
    if !first.is_text() || first.next_sibling().is_some() {
        return None;
    }
    first.text()
}

fn iq<'a, 'i>(body: Node<'a, 'i>, id: &str) -> Option<Node<'a, 'i>> {
    child(body, CLIENT, "iq")
        .filter(|n| attr(*n, "type") == Some("result") && attr(*n, "id") == Some(id))
}

enum Expect {
    Stanza,
    Accepted,
    Closed,
}

struct Session<P> {
    post: P,
    rid: u64,
    sid: Option<String>,
}

impl<P, F> Session<P>
where
    P: FnMut(String) -> F,
    F: Future<Output = Reply<String>>,
{
    async fn exchange<T>(
        &mut self,
        attributes: &str,
        payload: &str,
        expect: Expect,
        read: impl Fn(Node<'_, '_>) -> Reply<T>,
    ) -> Reply<T> {
        // A connection manager can acknowledge the HTTP request before the
        // stream features or IQ result arrive. Poll with new IDs, never replay.
        for attempt in 0..=2 {
            let (attributes, payload) = if attempt == 0 {
                (attributes, payload)
            } else {
                ("", "")
            };
            let sid = self
                .sid
                .as_deref()
                .map_or_else(String::new, |s| format!(" sid='{}'", escape(s)));
            let rid = self.rid;
            self.rid += 1;
            let request =
                format!("<body xmlns='{BOSH}' rid='{rid}'{sid}{attributes}>{payload}</body>");
            let raw = (self.post)(request).await?;
            let doc = Document::parse_with_options(
                &raw,
                ParsingOptions {
                    nodes_limit: 2048,
                    ..Default::default()
                },
            )
            .map_err(|_| INVALID)?;
            let body = doc.root_element();
            let expected_type = matches!(expect, Expect::Closed).then_some("terminate");
            if !body.has_tag_name((BOSH, "body"))
                || attr(body, "type") != expected_type
                || attr(body, "condition").is_some()
                || attr(body, "secure").is_some_and(|v| !matches!(v, "true" | "1"))
                || body.children().any(|n| {
                    n.has_tag_name((STREAM, "error"))
                        || n.has_tag_name((SASL, "failure"))
                        || attr(n, "type") == Some("error")
                        || (!matches!(expect, Expect::Stanza)
                            && n.is_element()
                            && !["message", "presence", "iq"]
                                .iter()
                                .any(|&tag| n.has_tag_name((CLIENT, tag))))
                        || (n.is_text() && n.text().is_some_and(|t| !t.trim().is_empty()))
                })
            {
                return Err(INVALID);
            }
            match (&self.sid, attr(body, "sid")) {
                (None, Some(sid))
                    if (1..=1024).contains(&sid.len()) && !sid.contains(char::is_whitespace) =>
                {
                    self.sid = Some(sid.to_owned());
                }
                (Some(previous), Some(value)) if previous == value => {}
                (Some(_), None) => {}
                _ => return Err(INVALID),
            }
            if matches!(expect, Expect::Stanza) && !body.children().any(|n| n.is_element()) {
                continue;
            }
            return read(body);
        }
        Err("The XMPP server did not return the expected stanza.")
    }
}

async fn publish<F: Future<Output = Reply<String>>>(
    sender: &str,
    password: &str,
    recipient: &str,
    message: &str,
    post: impl FnMut(String) -> F,
) -> Reply<()> {
    validate(sender, recipient)?;
    let (local, domain) = bare(sender).ok_or(LOGIN)?;
    if password.is_empty() || password.contains('\0') {
        return Err(LOGIN);
    }
    if message.trim().is_empty() || !message.chars().all(xml_char) {
        return Err("The post cannot be represented as an XMPP message.");
    }

    // RIDs must stay below 2^53 throughout the session.
    let random = rchat_crypto::random::array().map_err(|_| "Could not start an XMPP session.")?;
    let id = u64::from_be_bytes(
        rchat_crypto::random::array().map_err(|_| "Could not create an XMPP message ID.")?,
    );
    let mut bosh = Session {
        post,
        rid: (u64::from_be_bytes(random) >> 12) + 1,
        sid: None,
    };
    let stream = format!(" to='{domain}' xml:lang='en' xmlns:xmpp='{XBOSH}'");
    let open = format!(
        "{stream} xmpp:version='1.0' ver='1.6' hold='1' wait='5' content='text/xml; charset=utf-8'"
    );
    bosh.exchange(&open, "", Expect::Stanza, |body| {
        let mechanisms = child(body, STREAM, "features")
            .and_then(|features| child(features, SASL, "mechanisms"))
            .ok_or(LOGIN)?;
        mechanisms
            .children()
            .any(|n| n.has_tag_name((SASL, "mechanism")) && text(n) == Some("PLAIN"))
            .then_some(())
            .ok_or(LOGIN)
    })
    .await?;

    {
        let plain = Zeroizing::new(format!("\0{local}\0{password}"));
        let mut auth = Zeroizing::new(format!("<auth xmlns='{SASL}' mechanism='PLAIN'>"));
        STANDARD.encode_string(plain.as_bytes(), &mut auth);
        auth.push_str("</auth>");
        bosh.exchange("", &auth, Expect::Stanza, |body| {
            child(body, SASL, "success").map(|_| ()).ok_or(LOGIN)
        })
        .await
        .map_err(|_| LOGIN)?;
    }

    let restart = format!("{stream} xmpp:restart='true'");
    let legacy_session = bosh
        .exchange(&restart, "", Expect::Stanza, |body| {
            let features = child(body, STREAM, "features").ok_or(RESOURCE)?;
            child(features, BIND, "bind").ok_or(RESOURCE)?;
            Ok(child(features, SESSION, "session")
                .is_some_and(|s| child(s, SESSION, "optional").is_none()))
        })
        .await?;

    let bind = format!("<iq xmlns='{CLIENT}' id='bind' type='set'><bind xmlns='{BIND}'/></iq>");
    bosh.exchange("", &bind, Expect::Stanza, |body| {
        let (account, assigned) = iq(body, "bind")
            .and_then(|n| child(n, BIND, "bind"))
            .and_then(|n| child(n, BIND, "jid"))
            .and_then(text)
            .and_then(|jid| jid.split_once('/'))
            .ok_or(RESOURCE)?;
        if !account.eq_ignore_ascii_case(sender) || !resource(assigned) {
            return Err(RESOURCE);
        }
        Ok(())
    })
    .await?;
    if legacy_session {
        let start = format!(
            "<iq xmlns='{CLIENT}' id='session' type='set'><session xmlns='{SESSION}'/></iq>"
        );
        bosh.exchange("", &start, Expect::Stanza, |body| {
            iq(body, "session")
                .map(|_| ())
                .ok_or("XMPP session establishment failed.")
        })
        .await?;
    }

    let stanza = format!(
        "<message xmlns='{CLIENT}' to='{}' type='chat' id='post-{id}'><body>{}</body></message>",
        escape(recipient),
        escape(message)
    );
    bosh.exchange("", &stanza, Expect::Accepted, |_| Ok(()))
        .await
        .map_err(|_| UNCERTAIN)?;
    bosh.exchange(" type='terminate'", "", Expect::Closed, |_| Ok(()))
        .await
        .map_err(|_| UNCERTAIN)
}

async fn post(http: &Client, endpoint: &Url, data: String) -> Reply<String> {
    let mut response = http
        .post(endpoint.clone())
        .header(CACHE_CONTROL, "no-store")
        .header(CONTENT_TYPE, "text/xml; charset=utf-8")
        .body(data)
        .send()
        .await
        .map_err(|_| TRANSPORT)?;
    if response.status() != StatusCode::OK
        || response.url() != endpoint
        || response.headers().contains_key(CONTENT_RANGE)
    {
        return Err(TRANSPORT);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| TRANSPORT)? {
        if chunk.len() > MAX_REPLY - bytes.len() {
            return Err(INVALID);
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| INVALID)
}

pub(super) async fn send(
    http: &reqwest::Client,
    endpoint: &url::Url,
    sender: &str,
    password: &str,
    recipient: &str,
    text: &str,
) -> Result<(), &'static str> {
    if endpoint.scheme() != "https"
        || !endpoint.has_host()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
        || endpoint.query().is_some()
    {
        return Err(TRANSPORT);
    }
    publish(sender, password, recipient, text, |data| {
        post(http, endpoint, data)
    })
    .await
}
