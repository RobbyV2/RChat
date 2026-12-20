//! Browser ICE host candidates are single-label .local names. Keep the DNS work
//! local, short and bounded. Never pass a name from a remote offer to system DNS.
use futures_util::future::join_all;
use rchat_p2p::proto::signal::{CANDIDATE_MAX, SDP_MAX};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use webrtc_mdns::{config::Config, conn::DnsConn};

const MAX_NAMES: usize = 8;
const MAX_LINES: usize = 32;

fn host(line: &str) -> Option<&str> {
    if line.len() > CANDIDATE_MAX {
        return None;
    }
    let mut fields = line.strip_prefix("candidate:")?.split_ascii_whitespace();
    let (foundation, component, transport, priority) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    let (name, port, typ, kind) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if foundation.is_empty()
        || component != "1"
        || !transport.eq_ignore_ascii_case("udp")
        || priority.parse::<u32>().is_err()
        || port.parse::<u16>().ok()? == 0
        || typ != "typ"
        || kind != "host"
    {
        return None;
    }
    let label = name.strip_suffix(".local")?;
    (label.len() <= 63
        && !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    .then_some(name)
}

fn numeric(line: &str, ip: IpAddr) -> Option<String> {
    if ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    let mut fields: Vec<_> = line.split_ascii_whitespace().collect();
    let ip = ip.to_string();
    *fields.get_mut(4)? = &ip;
    Some(fields.join(" "))
}

pub(super) async fn resolved(remote: &str) -> Vec<String> {
    if remote.len() > SDP_MAX {
        return vec![];
    }
    let lines: Vec<_> = remote
        .lines()
        .filter_map(|raw| {
            let line = raw.strip_prefix("a=").unwrap_or(raw);
            Some((line, host(line)?))
        })
        .take(MAX_LINES)
        .collect();
    if lines.is_empty() {
        return vec![];
    }
    let names: BTreeSet<_> = lines.iter().map(|&(_, name)| name).collect();
    let config = Config {
        query_interval: Duration::from_millis(250),
        ..Config::default()
    };
    let Ok(conn) = DnsConn::server((Ipv4Addr::UNSPECIFIED, 5353).into(), config) else {
        return vec![];
    };
    let resolver = &conn;
    let lookup = |name| async move {
        let (_keep, stop) = mpsc::channel(1);
        let (_, from) = timeout(Duration::from_millis(800), resolver.query(name, stop))
            .await
            .ok()?
            .ok()?;
        Some((name, from.ip()))
    };
    let answers: BTreeMap<_, _> = join_all(names.into_iter().take(MAX_NAMES).map(lookup))
        .await
        .into_iter()
        .flatten()
        .collect();
    let _ = conn.close().await;
    lines
        .into_iter()
        .filter_map(|(line, name)| numeric(line, *answers.get(name)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use str0m::Candidate;

    #[test]
    fn only_udp_host_candidates_with_local_names_can_be_resolved() {
        let line = "candidate:1 1 UDP 2122260223 peer-1.local 5017 typ host generation 0";
        assert_eq!(host(line), Some("peer-1.local"));
        for name in [
            "",
            "peer.local.example",
            "multi.label.local",
            "example.org",
            "-x.local",
            "127.0.0.1",
        ] {
            assert!(host(&line.replace("peer-1.local", name)).is_none());
        }
        for (from, to) in [
            ("UDP", "tcp"),
            ("host", "relay"),
            ("5017", "0"),
            ("5017", "65536"),
        ] {
            assert!(host(&line.replace(from, to)).is_none());
        }
        let ip: IpAddr = "192.0.2.8".parse().unwrap();
        let resolved = numeric(line, ip).unwrap();
        let candidate = Candidate::from_sdp_string(&resolved).unwrap();
        assert_eq!(candidate.addr(), (ip, 5017).into());
    }
}
