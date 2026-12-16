//! The crates of the P2P core keep their layers: what each may depend on, checked on the
//! resolved dependency graph.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

struct Graph {
    names: BTreeMap<String, String>,
    deps: BTreeMap<String, Vec<String>>,
}

fn graph() -> Graph {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo metadata runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("metadata is JSON");
    let names = meta["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .map(|p| (text(&p["id"]), text(&p["name"])))
        .collect();
    let deps = meta["resolve"]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| {
            let normal = node["deps"]
                .as_array()
                .expect("deps")
                .iter()
                .filter(|dep| {
                    dep["dep_kinds"]
                        .as_array()
                        .expect("kinds")
                        .iter()
                        .any(|kind| kind["kind"].is_null())
                })
                .map(|dep| text(&dep["pkg"]))
                .collect();
            (text(&node["id"]), normal)
        })
        .collect();
    Graph { names, deps }
}

fn text(v: &Value) -> String {
    v.as_str().expect("a string").to_string()
}

impl Graph {
    fn id(&self, name: &str) -> &str {
        self.names
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(id, _)| id.as_str())
            .unwrap_or_else(|| panic!("{name} is no package"))
    }

    /// The names of what `name` depends on outside tests and build scripts, at any depth.
    fn reach(&self, name: &str) -> BTreeSet<&str> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![self.id(name)];
        while let Some(id) = todo.pop() {
            for dep in &self.deps[id] {
                if seen.insert(self.names[dep].as_str()) {
                    todo.push(dep);
                }
            }
        }
        seen
    }

    /// The names of what `name` depends on directly.
    fn direct(&self, name: &str) -> BTreeSet<&str> {
        self.deps[self.id(name)]
            .iter()
            .map(|dep| self.names[dep].as_str())
            .collect()
    }
}

const CORE: [&str; 5] = [
    "rchat-p2p-proto",
    "rchat-p2p-acl",
    "rchat-p2p",
    "rchat-p2p-wasm",
    "rchat-p2p-native",
];

#[test]
fn no_crate_of_the_core_reaches_the_profanity_filter() {
    let graph = graph();
    for name in CORE {
        assert!(
            !graph.reach(name).contains("rchat-profanity"),
            "{name} reaches the profanity filter"
        );
    }
}

#[test]
fn the_pure_crates_reach_no_runtime_and_no_browser() {
    let graph = graph();
    let outside = [
        "tokio",
        "wasm-bindgen",
        "js-sys",
        "web-sys",
        "reqwest",
        "redb",
    ];
    for name in ["rchat-p2p-proto", "rchat-p2p-acl", "rchat-p2p"] {
        let direct = graph.direct(name);
        for dep in outside {
            assert!(!direct.contains(dep), "{name} depends on {dep}");
        }
        assert!(
            !direct.contains("getrandom"),
            "{name} draws randomness on its own"
        );
    }
    for name in ["rchat-p2p-proto", "rchat-p2p-acl"] {
        assert!(!graph.direct(name).contains("futures"), "{name} is async");
    }
}

#[test]
fn each_layer_sits_on_the_ones_below() {
    let graph = graph();
    let core = |name: &str| -> Vec<&str> {
        graph
            .direct(name)
            .into_iter()
            .filter(|dep| dep.starts_with("rchat-p2p"))
            .collect()
    };
    assert_eq!(core("rchat-p2p-proto"), Vec::<&str>::new());
    assert_eq!(core("rchat-p2p-acl"), ["rchat-p2p-proto"]);
    assert_eq!(core("rchat-p2p"), ["rchat-p2p-acl", "rchat-p2p-proto"]);
    assert_eq!(core("rchat-p2p-wasm"), ["rchat-p2p"]);
    assert_eq!(core("rchat-p2p-native"), ["rchat-p2p"]);
}
