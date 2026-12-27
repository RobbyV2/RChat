use super::*;

const TEXT: &str = r#"(module
  (memory (export "memory") 1 2)
  (func (export "rchat_plugin_abi") (result i32) i32.const 1)
  (func (export "rchat_alloc") (param i32) (result i32) i32.const 128)
  (func (export "rchat_on_message") (param i32 i32) (result i64)
    local.get 0 i32.const 65 i32.store8
    local.get 0 i64.extend_i32_u i64.const 32 i64.shl
    local.get 1 i64.extend_i32_u i64.or))"#;

fn module(id: &str, depends: Value, source: &str) -> Installed {
    let wasm = wat::parse_str(source).unwrap();
    let mut value = manifest();
    value["id"] = json!(id);
    value["depends"] = depends;
    value["parts"]["wasm"] = json!("plugin.wasm");
    value["abi"] = json!("rchat-1");
    value["files"]["plugin.wasm"] = json!(package::digest(&wasm));
    let mut files = entries(value, Some(1));
    files.push(("plugin.wasm", wasm));
    let package = Package::inspect(zip(&files, true)).unwrap();
    package.verify(None).unwrap();
    Installed {
        package,
        grants: Grants::from(["read:messages".into()]),
        enabled: None,
    }
}

#[test]
fn validate_instructions_types_and_bounded_private_resources_without_execution() {
    let valid = wat::parse_str(TEXT).unwrap();
    assert_eq!(wasm::validate(&valid), Ok(wasm::Dispatch::Message));
    let mut truncated = valid;
    truncated.pop();
    assert_eq!(wasm::validate(&truncated), Err(Exit::Refused));
    for change in [
        TEXT.replace("1 2)", "1)"),
        TEXT.replace("1 2)", "0 2)"),
        TEXT.replace("1 2)", "1 1025)"),
        TEXT.replace("1 2)", "1 2 shared)"),
        TEXT.replace("1 2)", "1 2) (table 1 funcref)"),
        TEXT.replace("1 2)", "1 2) (table 1 65537 funcref)"),
        TEXT.replace("1 2)", "1 2) (func $boot) (start $boot)"),
        TEXT.replace("1 2)", r#"1 2) (func (export "_start"))"#),
        TEXT.replace("1 2)", r#"1 2) (func (export "wasi_thread_start"))"#),
        TEXT.replace(
            "(module",
            r#"(module (import "wasi_snapshot_preview1" "path_open" (func))"#,
        ),
        TEXT.replace("(module", r#"(module (import "rchat" "log" (func))"#),
        TEXT.replace("(module", r#"(module (import "env" "fetch" (func))"#),
        TEXT.replace(
            r#"(memory (export "memory") 1 2)"#,
            r#"(import "env" "memory" (memory 1 2)) (export "memory" (memory 0))"#,
        ),
        TEXT.replace("rchat_alloc", "other"),
        TEXT.replace("rchat_on_message", "other"),
        TEXT.replace("(param i32) (result i32)", "(param i64) (result i32)"),
        TEXT.replace("i32.const 128", "i64.const 128"),
        TEXT.replace(
            "i32.const 128",
            "v128.const i32x4 0 0 0 0 drop i32.const 128",
        ),
    ] {
        assert_eq!(
            wasm::validate(&wat::parse_str(&change).unwrap()),
            Err(Exit::Refused),
            "{change}"
        );
    }
}

fn with_store(test: impl FnOnce(&Store<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(dir.path()).unwrap();
    let account = book.login("example.test", "alice").unwrap();
    book.remember(&account, "site").unwrap();
    let local = book.resolve(Some("example.test"), None, true).unwrap();
    let vault = book
        .unlock(&local, false, |_| {
            Ok(Secret::new("test plugin passphrase".into()))
        })
        .unwrap();
    test(&Store {
        local: &local,
        vault: vault.as_ref(),
    });
}

#[test]
fn execution_requires_the_current_sealed_dependency_and_grants() {
    with_store(|store| {
        let mut dep = module("dep", json!({}), TEXT);
        let mut root = module("root", json!({"dep":"^1.0.0"}), TEXT);
        assert!(matches!(store.resolve(&root, false), Err(Exit::Conflict)));
        store.save(&dep, true).unwrap();
        assert!(matches!(store.resolve(&root, true), Err(Exit::Disabled)));
        dep.enabled = Some(store.resolve(&dep, true).unwrap().pin);
        store.save(&dep, false).unwrap();
        let plan = store.resolve(&root, true).unwrap();
        assert!(matches!(
            runtime::execute(store, &root, &plan, Some("abc")),
            Err(Exit::Disabled)
        ));
        runtime::execute(store, &root, &plan, None).unwrap();
        root.enabled = Some(plan.pin.clone());
        store.save(&root, true).unwrap();
        let mut root = store.get("root").unwrap();
        assert!(
            store
                .list()
                .unwrap()
                .iter()
                .all(|row| row.ends_with("enabled"))
        );
        assert_eq!(
            runtime::execute(store, &root, &plan, Some("abc"))
                .unwrap()
                .as_deref(),
            Some("Abc")
        );
        assert_eq!(store.check_dependents("dep", None), Err(Exit::Conflict));
        assert_eq!(
            store.check_dependents("dep", Some("2.0.0")),
            Err(Exit::Conflict)
        );
        store.check_dependents("dep", Some("1.1.0")).unwrap();
        root.grants.clear();
        assert_eq!(
            runtime::execute(store, &root, &plan, Some("abc")),
            Err(Exit::Refused)
        );
        root.grants.insert("read:messages".into());

        disable(store, "dep").unwrap();
        assert!(
            store
                .list()
                .unwrap()
                .iter()
                .any(|row| row.ends_with("blocked by dependency changes"))
        );
        assert!(matches!(store.resolve(&root, true), Err(Exit::Disabled)));
        assert_eq!(
            runtime::execute(store, &root, &plan, Some("abc")),
            Err(Exit::Conflict)
        );
        dep.grants.insert("read:encrypted".into());
        dep.enabled = Some(store.resolve(&dep, true).unwrap().pin);
        store.save(&dep, false).unwrap();
        let changed = store.resolve(&root, true).unwrap();
        assert_ne!(plan.pin, changed.pin);
        assert_eq!(
            runtime::execute(store, &root, &changed, Some("abc")),
            Err(Exit::Disabled)
        );
        dep.grants.clear();
        assert!(matches!(store.resolve(&dep, true), Err(Exit::Refused)));
    });
}

#[test]
fn metered_activation_dispatch_memory_and_inert_imports() {
    with_store(|store| {
        let run = |source: &str, input: &str| {
            let mut item = module("sample", json!({}), source);
            let plan = store.resolve(&item, true).unwrap();
            item.enabled = Some(plan.pin.clone());
            runtime::execute(store, &item, &plan, Some(input))
        };
        let module_with = |code: &str| TEXT.replace("(module", &format!("(module {code}"));
        let inert = module_with(
            r#"
            (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "environ_sizes_get" (func $env (param i32 i32) (result i32)))
            (func (export "_initialize")
              i32.const 1 i32.const 0 i32.const 0 i32.const 0 call $write i32.const 8 i32.ne if unreachable end
              i32.const 16 i32.const 99 i32.store
              i32.const 16 i32.const 20 call $env if unreachable end
              i32.const 16 i32.load if unreachable end)"#,
        );
        assert_eq!(run(&inert, "abc").unwrap().as_deref(), Some("Abc"));
        let bounded = module_with(
            r#"(func (export "_initialize")
            i32.const 2 memory.grow i32.const -1 i32.ne if unreachable end
            memory.size i32.const 1 i32.ne if unreachable end)"#,
        );
        assert_eq!(run(&bounded, "abc").unwrap().as_deref(), Some("Abc"));
        let recursion = module_with(r#"(func $init (export "_initialize") call $init)"#);
        assert_eq!(run(&recursion, "abc"), Err(Exit::Limit));
        let exit = module_with(
            r#"
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (func (export "_initialize") i32.const 0 call $exit)"#,
        );
        assert_eq!(run(&exit, "abc"), Err(Exit::Refused));
        for endless in [
            module_with(r#"(func (export "_initialize") (loop br 0))"#),
            TEXT.replace("i32.const 128", "(loop br 0) i32.const 128"),
            TEXT.replace("i64.or", "i64.or (loop br 0)"),
            module_with(r#"(func (export "rchat_free") (param i32 i32) (loop br 0))"#),
        ] {
            assert_eq!(run(&endless, "abc"), Err(Exit::Limit));
        }
        for bad in [
            TEXT.replace("i32.const 1)", "i32.const 2)"),
            TEXT.replace("i32.const 128", "i32.const 0"),
            TEXT.replace("i32.const 128", "i32.const 65535"),
            TEXT.replace("i32.const 65", "i32.const 255"),
            TEXT.replace("i64.or", "i64.or drop i64.const 131073"),
            TEXT.replace("i64.or", "i64.or drop i64.const -4294967293"),
        ] {
            assert_eq!(run(&bad, "abc"), Err(Exit::Refused));
        }
        assert_eq!(
            run(TEXT, &"a".repeat(runtime::MESSAGE + 1)),
            Err(Exit::Limit)
        );
        let sdk = r#"(module
            (memory (export "memory") 1 1)
            (func (export "rchat_plugin_abi") (result i32) i32.const 1)
            (func (export "rchat_alloc") (param i32) (result i32) local.get 0 i32.const 32 i32.mul)
            (func (export "rchat_free") (param i32 i32))
            (func (export "rchat_activate") (result i32) i32.const 0)
            (func (export "rchat_dispatch") (param i32 i32 i32)
              local.get 0 i32.const 7 i32.store
              local.get 0 local.get 2 i32.store offset=4))"#;
        let raw = run(sdk, "abc").unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap(),
            json!({"status":7,"length":3})
        );
        let event = sdk
            .split("(func (export \"rchat_dispatch\")")
            .next()
            .unwrap()
            .to_owned()
            + r#"(func (export "rchat_dispatch") (param i32 i64 i32 i32) (result i32) local.get 3))"#;
        assert_eq!(run(&event, "abc").unwrap().as_deref(), Some("3"));
    });
}

#[test]
fn one_echoed_line_is_bounded_and_preserves_spaces() {
    assert_eq!(
        message(&b"  sample  \r\nignored"[..]).unwrap().as_str(),
        "  sample  "
    );
    assert_eq!(message(&b"\n"[..]), Err(Exit::Cancelled));
    assert_eq!(
        message(&vec![b'x'; runtime::MESSAGE + 1][..]),
        Err(Exit::Limit)
    );
}

#[test]
fn signed_js_requires_activation_and_only_receives_the_supplied_line() {
    with_store(|store| {
        let worker = b"export function activate({plugin}) { if (!plugin.id) throw Error() } export function onMessage(text) { return text.toUpperCase() }";
        let mut doc = manifest();
        doc["files"]["worker.js"] = json!(package::digest(worker));
        let mut files = entries(doc, Some(1));
        files
            .iter_mut()
            .find(|(name, _)| *name == "worker.js")
            .unwrap()
            .1 = worker.to_vec();
        let package = Package::inspect(zip(&files, true)).unwrap();
        package.verify(None).unwrap();
        let mut item = Installed {
            package,
            grants: Grants::new(),
            enabled: None,
        };
        assert!(matches!(store.resolve(&item, true), Err(Exit::Refused)));
        item.grants.insert("read:messages".into());
        let plan = store.resolve(&item, true).unwrap();
        assert_eq!(
            runtime::execute(store, &item, &plan, Some("hi")),
            Err(Exit::Disabled)
        );
        runtime::execute(store, &item, &plan, None).unwrap();
        item.enabled = Some(plan.pin.clone());
        assert_eq!(
            runtime::execute(store, &item, &plan, Some("hi"))
                .unwrap()
                .as_deref(),
            Some("HI")
        );
    });
}
