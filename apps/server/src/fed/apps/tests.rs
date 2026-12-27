use super::*;

#[test]
fn every_link_method_checks_the_statement_and_requires_a_positive_receipt() {
    for step in Step::ALL {
        let statement = vec![42; 64 * 1024];
        let encoded = step.encode(statement.clone()).unwrap();
        assert_eq!(step.statement(&encoded).unwrap(), statement);
        assert!(step.encode(Vec::new()).is_none());
        assert!(step.encode(vec![1; 64 * 1024 + 1]).is_none());
        assert_eq!(step.statement(&[]), Err(pb::Malformed::Range));
        assert_eq!(
            step.statement(&vec![0; MAX_BODY + 1]),
            Err(pb::Malformed::TooLarge)
        );
        assert!(step.received(&step.receipt()));
        assert!(!step.received(&[]));
        assert!(!step.received(&[8, 0]));
    }
}

#[test]
fn link_transport_only_accepts_registered_methods_on_trusted_peers() {
    let svc = Service::of_method(Step::Offer.method()).unwrap();
    for step in Step::ALL {
        assert_eq!(Service::of_method(step.method()), Some(svc));
    }
    assert!(Service::of_method("/rchat.fed.v1.LinksService/Query").is_none());
    let mut row = peers::Record::new("other.example");
    row.health.id = Some("pinned".into());
    row.negotiated = true;
    assert!(permitted(&row).is_none());
    row.allowed = true;
    assert_eq!(permitted(&row), Some("pinned"));
    row.health.pending_keys = Some(Vec::new());
    assert!(permitted(&row).is_none());
}
