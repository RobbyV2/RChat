use super::*;

fn item(id: &str, depends: Value) -> Installed {
    let mut doc = manifest();
    doc["id"] = json!(id);
    doc["depends"] = depends;
    Installed {
        package: package(doc, None),
        grants: Grants::from(["read:messages".into()]),
        enabled: None,
    }
}

#[test]
fn version_ranges_follow_the_web_plugins_exact_and_prerelease_rules() {
    let matches = |version, range| {
        dependencies::requirement(range)
            .unwrap()
            .matches(&package::version(version).unwrap())
    };
    assert!(matches("1.2.3", "1.2.3"));
    assert!(!matches("1.2.4", "1.2.3"));
    assert!(matches("1.2.4", ">= 1.2.3, <2.0.0"));
    assert!(matches("0.3.4", "^0.3.0"));
    assert!(!matches("0.4.0", "^0.3.0"));
    assert!(!matches("1.3.0", "~1.2.0"));
    assert!(!matches("1.2.3-beta", "^1.2.0"));
    assert!(matches("1.2.3-beta", ">=1.2.3-alpha, <2.0.0"));
    for range in [
        "*",
        "^1",
        "1.2",
        ">=1.0.0 || <0.1.0",
        "1.0.0,",
        "1.2.x",
        "9007199254740992.0.0",
    ] {
        let mut doc = manifest();
        doc["depends"] = json!({"helper":range});
        assert!(matches!(
            Package::inspect(zip(&entries(doc, None), false)),
            Err(Exit::Refused)
        ));
    }
}

#[test]
fn resolve_shared_dependency_once_but_check_all_incoming_ranges() {
    let root = item("main", json!({"left":"1.0.0", "right":"1.0.0"}));
    for right in ["^1.0.0", ">=2.0.0"] {
        let mut loads = 0;
        let plan = dependencies::resolve(&root, false, |id| {
            loads += 1;
            Ok(match id {
                "left" => item("left", json!({"common":"~1.0.0"})),
                "right" => item("right", json!({"common":right})),
                "common" => item("common", json!({})),
                _ => panic!("unexpected dependency"),
            })
        });
        assert_eq!(loads, 3);
        if right.starts_with('^') {
            let plan = plan.unwrap();
            assert_eq!(
                plan.order.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
                ["common", "left", "right"]
            );
        } else {
            assert!(matches!(plan, Err(Exit::Conflict)));
        }
    }
}

#[test]
fn refuse_missing_misidentified_cyclic_and_incompatible_dependencies() {
    let root = item("main", json!({"helper":"1.0.0"}));
    assert!(matches!(
        dependencies::resolve(&root, false, |_| Err(Exit::Missing)),
        Err(Exit::Conflict)
    ));
    assert!(matches!(
        dependencies::resolve(&root, false, |_| Err(Exit::Refused)),
        Err(Exit::Refused)
    ));
    assert!(matches!(
        dependencies::resolve(&root, false, |_| Ok(item("different", json!({})))),
        Err(Exit::Conflict)
    ));
    assert!(matches!(
        dependencies::resolve(&root, false, |_| Ok(item(
            "helper",
            json!({"main":"1.0.0"})
        ))),
        Err(Exit::Conflict)
    ));
    let root = item("main", json!({"helper":"2.0.0"}));
    assert!(matches!(
        dependencies::resolve(&root, false, |_| Ok(item("helper", json!({})))),
        Err(Exit::Conflict)
    ));
}
