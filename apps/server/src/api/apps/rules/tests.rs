use super::*;
use serde_json::json;

fn actor(name: &str) -> Actor {
    Actor {
        name: name.into(),
        now: 1_800_000_000_000,
        ..Default::default()
    }
}

fn definition() -> Value {
    json!({
        "format":1, "id":"homework", "version":"1.0.0", "name":"Homework",
        "author":{"name":"Examples"},
        "roles":[{"name":"Teacher","label":"Teacher","bind":"admins"}],
        "collections":[{
            "name":"work", "fields":[
                {"name":"title","type":"text","max":16,"required":true},
                {"name":"published","type":"bool","default":false},
                {"name":"score","type":"number","min":0,"max":100},
                {"name":"due","type":"time"},
                {"name":"state","type":"choice","choices":["draft","done"],"default":"draft"}
            ],
            "see":"author == me || published || me.role(\"Teacher\")",
            "create":"author == me && !published",
            "delete":"author == me && !published",
            "update":[
                {"fields":["title","state"],"rule":"author == me && !old.published"},
                {"fields":"*","rule":"me.role(\"Teacher\")"}
            ],
            "see_fields":[{"fields":["score","author"],"rule":"me.role(\"Teacher\")"}]
        }],
        "pages":[{"route":"/work","title":"Work","view":{"c":"table","collection":"work"}}]
    })
}

#[test]
fn role_checks_are_exact_and_bad_branches_never_grant_access() {
    let a = Actor {
        roles: vec!["Teacher".into()],
        manager: true,
        ..actor("alice")
    };
    let values = json!({"enabled":true,"title":"ÁB", "tags":[1,2,3]});
    for source in [
        "me.admin && !me.owner && me.role(\"Teacher\")",
        "false || enabled && author == me.id",
        "(author == me || me.owner) && record.enabled # permission",
        "me.member && !me.guest && !me.role(\"teacher\")",
        "len(title) == 2 && lower(title) == \"Áb\"",
        "contains(tags, 1.0) && 3 in tags && !(4 in [null,1,2])",
        "1 + 2 - 3 == 0 && !false",
        "now - hours(24) < now && days(1) == minutes(1440)",
    ] {
        assert!(allowed(source, &a, "alice", &values), "{source}");
    }
    for source in [
        "",
        "  ",
        "# comment",
        "true ||",
        "true || unknown",
        "false && nope || true",
        "true || me.can(\"teach\", id)",
        "!me.link(\"other\")",
        "!exists(work,true)",
        "true || 3",
        "!missing",
        "me.role(Teacher)",
        "me.role(\"Teach\")",
        "me.role(\"Teacher\")junk",
        "me.role(\"Teacher\", true)",
        "author == me == true",
        "!me.owner || old.enabled",
        "0 || true",
        "true || title == true",
        "true || tags == tags",
        "true || +1 == 1",
        "true || 1e300 > 0",
        "true || 9007199254740992 > 0",
        "true || \"bad\\t\" == title",
        "true || \"\0\" == title",
    ] {
        assert!(!allowed(source, &a, "alice", &values), "{source}");
    }
    assert!(!allowed("true", &actor(""), "", &values));
}

#[test]
fn parser_limits_apply_even_to_unneeded_branches() {
    for source in [
        format!("true #{}", "x".repeat(2048)),
        format!("{}true", "!".repeat(40)),
        format!("{}true{}", "(".repeat(32), ")".repeat(32)),
        format!("true || \"{}\" == \"\"", "x".repeat(257)),
        format!("true || 1 in [{}]", vec!["1"; 65].join(",")),
        format!("true || 1 in [{}]", vec!["1+1+1"; 64].join(",")),
    ] {
        assert!(!allowed(&source, &actor("alice"), "alice", &json!({})));
    }
}

#[test]
fn scopes_types_and_choices_are_checked_before_install() {
    let mut def = definition();
    validate(&def).unwrap();
    for bad in [
        "true || old.published",
        "true || args.published",
        "true || me.role(\"Unknown\")",
        "published == 1",
        "title < \"z\"",
        "state == \"deleted\"",
        "state in [\"deleted\"]",
        "state in [state,\"deleted\"]",
        "title && true",
        "score == due",
        "now + 1 > due",
        "me.can(\"grade\", score)",
        "record.id != null",
        "record.title.text == null",
        "score",
        "true || typo",
    ] {
        def["collections"][0]["see"] = json!(bad);
        assert!(validate(&def).is_err(), "{bad}");
        assert!(
            visible(
                &def,
                "work",
                &actor("alice"),
                "alice",
                &json!({"title":"A"})
            )
            .is_none()
        );
    }
}

#[test]
fn only_covered_visible_fields_can_be_changed() {
    let def = definition();
    let alice = actor("alice");
    let bob = Actor {
        manager: true,
        owner: true,
        ..actor("bob")
    };
    let teacher = Actor {
        roles: vec!["Teacher".into()],
        ..actor("teacher")
    };
    let raw = json!({"title":"A","due":null});
    let draft = create(&def, "work", &alice, &raw).unwrap();
    assert_eq!(
        draft,
        json!({"title":"A","state":"draft","published":false})
    );
    assert!(visible(&def, "work", &bob, "alice", &draft).is_none());
    assert!(can_delete(&def, "work", &alice, "alice", &draft));
    assert!(!can_delete(&def, "work", &bob, "alice", &draft));
    let denied = update(&def, "work", &bob, "alice", &draft, &json!({"title":"X"})).unwrap_err();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert!(
        update(
            &def,
            "work",
            &alice,
            "alice",
            &draft,
            &json!({"title":"B","published":true})
        )
        .is_err()
    );
    let marked = update(
        &def,
        "work",
        &teacher,
        "alice",
        &draft,
        &json!({"score":100,"published":true}),
    )
    .unwrap();
    assert_eq!(
        visible(&def, "work", &bob, "alice", &marked).unwrap(),
        json!({"title":"A","state":"draft","published":true})
    );
    assert_eq!(
        visible(&def, "work", &teacher, "alice", &marked).unwrap(),
        marked
    );
    assert!(author_visible(&def, "work", &teacher, "alice", &marked));
    assert!(!author_visible(&def, "work", &bob, "alice", &marked));
    assert!(!can_delete(&def, "work", &alice, "alice", &marked));
    assert!(
        update(
            &def,
            "work",
            &alice,
            "alice",
            &marked,
            &json!({"title":"B"})
        )
        .is_err()
    );
    assert!(create(&def, "work", &alice, &json!({"title":"A","score":99})).is_err());
    assert!(create(&def, "work", &alice, &json!({"title":"A","author":"other"})).is_err());
}

#[test]
fn masking_checks_both_sides_of_a_patch_and_preserves_hidden_data() {
    let mut def = definition();
    let c = &mut def["collections"][0];
    c["update"] = json!([{"fields":"*","rule":"true"}]);
    c["see_fields"] = json!([{"fields":["score"],"rule":"published"}]);
    let a = actor("alice");
    let values = json!({"title":"A","score":75});
    for patch in [
        json!({"score":75}),
        json!({"score":null}),
        json!({"published":true,"score":75}),
    ] {
        assert!(update(&def, "work", &a, "alice", &values, &patch).is_err());
    }
    let changed = update(
        &def,
        "work",
        &a,
        "alice",
        &values,
        &json!({"title":"B","state":null}),
    )
    .unwrap();
    assert_eq!(changed["score"], 75);
    assert_eq!(changed["state"], "draft");
    let published = json!({"title":"A","score":75,"published":true});
    assert!(
        update(
            &def,
            "work",
            &a,
            "alice",
            &published,
            &json!({"published":false,"score":90})
        )
        .is_err()
    );
}

#[test]
fn typed_nested_data_has_no_null_keys_or_unchecked_values() {
    let mut def = definition();
    let c = &mut def["collections"][0];
    c["fields"].as_array_mut().unwrap().extend([
        json!({"name":"rows","type":"list","max":2,"of":{"type":"object","fields":[
            {"name":"value","type":"number","required":true},{"name":"name","type":"text","max":1}]}}),
        json!({"name":"flags","type":"choice","multiple":true,"choices":["a","b"]}),
        json!({"name":"person","type":"user"}),
        json!({"name":"access","type":"role"}),
        json!({"name":"meta","type":"object","fields":[{"name":"active","type":"bool"}]})
    ]);
    c["see"] = json!(
        "meta.active && person == me && len(rows) == 1 && \"a\" in flags && due < now + days(1)"
    );
    validate(&def).unwrap();
    let a = actor("alice");
    let values = json!({
        "title":"T","rows":[{"value":9007199254740991_i64,"name":null}],
        "flags":["a","b"],"person":"alice","access":"Teacher","meta":{"active":true},"due":a.now
    });
    let row = create(&def, "work", &a, &values).unwrap();
    assert_eq!(row["rows"], json!([{"value":9007199254740991_i64}]));
    assert!(visible(&def, "work", &a, "alice", &row).is_some());
    for bad in [
        json!({"rows":[{"value":1.7e308}]}),
        json!({"rows":[null]}),
        json!({"rows":[{"extra":true}]}),
        json!({"rows":[{"value":1,"name":"ab"}]}),
        json!({"due":8640000000000001_i64}),
        json!({"due":0.5}),
        json!({"score":101}),
        json!({"flags":["a","a"]}),
        json!({"flags":["c"]}),
        json!({"state":["draft"]}),
        json!({"access":"Other"}),
        json!({"person":"a".repeat(256)}),
        json!({"title":"a\0b"}),
        json!({"title":null}),
        json!({"meta":{"active":"true"}}),
        json!({"unused":null}),
    ] {
        let mut v = values.clone();
        v.as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(create(&def, "work", &a, &v).is_err(), "{bad}");
    }
}

#[test]
fn definition_rejects_missing_targets_hidden_search_and_unsupported_features() {
    for (path, value) in [
        ("/name", json!("Official Tools")),
        ("/author/name", json!("sуstem")),
        ("/id", json!("A")),
        ("/version", json!("1.0")),
        ("/collections/0/fields/0/name", json!("author")),
        ("/collections/0/fields/1/default", json!("true")),
        ("/collections/0/fields/2/max", json!(1e100)),
        ("/collections/0/see_fields/0/fields", json!(["id"])),
        ("/collections/0/update/0/fields", json!(["missing"])),
        ("/collections/0/fields/1/name", json!("title")),
        (
            "/pages/0/view",
            json!({"c":"image","src":"https://example.com"}),
        ),
        (
            "/pages/0/view",
            json!({"c":"image","src":"assets/../photo"}),
        ),
        ("/pages/0/view", json!({"c":"plugin"})),
        ("/pages/0/view", json!({"c":"not_a_view"})),
        (
            "/pages/0/view",
            json!({"c":"list","bind":{"query":"missing"}}),
        ),
        ("/roles/0/bind", json!("owner-or-everyone")),
    ] {
        let mut def = definition();
        *def.pointer_mut(path).unwrap() = value;
        assert!(validate(&def).is_err(), "{path}");
    }
    let mut def = definition();
    def["collections"][0]["see_fields"][0]["fields"] = json!(["title"]);
    def["collections"][0]["search"] = json!(["title"]);
    assert!(validate(&def).is_err());
    for key in ["privileges", "actions", "links", "migrations"] {
        let mut def = definition();
        def[key] = json!([{}]);
        assert!(validate(&def).is_err(), "{key}");
    }
}

#[test]
fn upgrades_preserve_stored_values_and_mask_and_index_history() {
    let old = definition();
    let mut next = old.clone();
    next["version"] = json!("1.0.1");
    next["collections"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"tag","type":"text","required":true,"default":"new"}));
    upgrade(&old, &next).unwrap();
    let row = visible(
        &next,
        "work",
        &actor("alice"),
        "alice",
        &json!({"title":"T"}),
    )
    .unwrap();
    assert_eq!(row["tag"], "new");
    for (pointer, value) in [
        ("/id", json!("other")),
        ("/version", json!("1.0.0")),
        ("/collections/0/fields/0/max", json!(15)),
        ("/collections/0/fields/1/default", json!(true)),
        ("/collections/0/fields/4/choices", json!(["draft"])),
        ("/collections/0/see_fields", json!([])),
    ] {
        let mut changed = next.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(upgrade(&old, &changed).is_err(), "{pointer}");
    }
    next["collections"][0]["indexes"] = json!([{"name":"titles","keys":["-title"],"unique":true}]);
    validate(&next).unwrap();
    assert!(upgrade(&old, &next).is_err());
    next["collections"][0]["fields"][0]["max"] = json!(65);
    assert!(validate(&next).is_err());
}

#[test]
fn signals_normalize_arguments_and_check_receiver_separately() {
    let mut def = definition();
    def["signals"] = json!([{"name":"hand","fields":[{"name":"up","type":"bool","default":true}],
        "send":"args.up", "receive":"me.role(\"Teacher\") && args.up"}]);
    validate(&def).unwrap();
    let a = actor("alice");
    let teacher = Actor {
        roles: vec!["Teacher".into()],
        ..actor("pat")
    };
    let data = signal(&def, "hand", &a, &json!({})).unwrap();
    assert_eq!(data, json!({"up":true}));
    assert!(receives(&def, "hand", &teacher, &data));
    assert!(!receives(&def, "hand", &a, &data));
    assert!(!receives(&def, "hand", &teacher, &json!({"up":"true"})));
    assert!(signal(&def, "hand", &a, &json!({"up":false})).is_err());
    assert!(signal(&def, "other", &a, &json!({})).is_err());
}

#[test]
fn document_shapes_and_sizes_are_checked() {
    let mut def = definition();
    def["collections"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"content","type":"doc","doc":{"kind":"sheet","max_kib":1}}));
    let a = actor("alice");
    for (kind, good, bad) in [
        (
            "sheet",
            json!({"tabs":[{"name":"One","cells":[{"at":"A1","input":"1"}]}]}),
            json!({"tabs":[{"name":"One","cells":[{"at":"XFE1","input":"1"}]}]}),
        ),
        ("rich", json!("A"), json!({"html":"A"})),
        ("text", json!("A"), json!("x".repeat(1025))),
        (
            "slides",
            json!({"slides":[{"title":"One","body":"Two"}]}),
            json!({"slides":[{"title":"One"}]}),
        ),
        (
            "scene",
            json!({"shapes":[{"kind":"oval","x":0,"y":50,"text":"hello"}]}),
            json!({"shapes":[{"kind":"oval","x":0,"y":101,"text":"hello"}]}),
        ),
    ] {
        def["collections"][0]["fields"][5]["doc"]["kind"] = json!(kind);
        validate(&def).unwrap();
        assert!(create(&def, "work", &a, &json!({"title":"T","content":good})).is_ok());
        assert!(create(&def, "work", &a, &json!({"title":"T","content":bad})).is_err());
    }
}

#[test]
fn definition_and_record_limits_count_encoded_bytes_and_nested_views() {
    let mut def = definition();
    def["limits"] = json!({"record_kib":1,"text_mib":1024});
    def["collections"][0]["limits"] = json!({"text_mib":1});
    def["collections"][0]["fields"][0]["max"] = json!(4096);
    validate(&def).unwrap();
    let err = create(
        &def,
        "work",
        &actor("alice"),
        &json!({"title":"☀".repeat(350)}),
    )
    .unwrap_err();
    assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
    for bad in [json!(0), json!(1025), json!("1"), json!(0.5)] {
        let mut invalid = def.clone();
        invalid["limits"]["text_mib"] = bad;
        assert!(validate(&invalid).is_err());
    }
    let mut view = json!({"c":"text","text":"Hello"});
    for _ in 0..32 {
        view = json!({"c":"row","children":[view]});
    }
    def["pages"][0]["view"] = view;
    assert!(validate(&def).is_err());
    def["pages"][0]["view"] = json!({"c":"text","text":"x".repeat(100_000)});
    assert!(validate(&def).is_err());
    def["pages"] = json!([]);
    def["description"] = json!("x".repeat(2 * 1024 * 1024));
    assert!(validate(&def).is_err());
}

#[test]
fn rollback_carries_newer_fields_without_exposing_or_accepting_them() {
    let def = definition();
    let a = actor("alice");
    let stored = json!({"title":"T","new_field":"later data"});
    let visible = visible(&def, "work", &a, "alice", &stored).unwrap();
    assert!(visible.get("new_field").is_none());
    let changed = update(&def, "work", &a, "alice", &stored, &json!({"title":"A"})).unwrap();
    assert_eq!(changed["new_field"], "later data");
    assert!(
        update(
            &def,
            "work",
            &a,
            "alice",
            &stored,
            &json!({"new_field":null})
        )
        .is_err()
    );
    assert!(create(&def, "work", &a, &stored).is_err());
}

#[test]
fn refresh_signal_accepts_a_bound_editor_and_typed_topic() {
    let mut def = definition();
    def["roles"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"Editor","label":"Editor","bind":"admins"}));
    def["signals"] = json!([{"name":"refresh","send":"me.role(\"Editor\")","receive":"true",
        "fields":[{"name":"topic","type":"text"}]}]);
    validate(&def).unwrap();
    let mut editor = Actor {
        manager: true,
        ..actor("pat")
    };
    editor.bind(&def);
    let topic = json!({"topic":"page"});
    let bob = actor("bob");
    assert_eq!(signal(&def, "refresh", &editor, &topic).unwrap(), topic);
    assert!(receives(&def, "refresh", &bob, &topic));
    assert!(signal(&def, "refresh", &bob, &topic).is_err());
    assert!(signal(&def, "refresh", &editor, &json!({"topic":2})).is_err());
}

#[test]
fn a_document_has_its_own_limit_and_cannot_hide_large_record_fields() {
    let mut def = definition();
    def["limits"] = json!({"record_kib":1});
    def["collections"][0]["fields"][0]["max"] = json!(4096);
    def["collections"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"content","type":"doc","doc":{"kind":"text","max_kib":128}}));
    validate(&def).unwrap();
    let alice = actor("alice");
    let mut values = json!({"title":"Title","content":"a".repeat(100_000)});
    assert!(create(&def, "work", &alice, &values).is_ok());
    values["title"] = json!("b".repeat(1200));
    assert!(create(&def, "work", &alice, &values).is_err());
    values["title"] = json!("Title");
    values["content"] = json!("a".repeat(140_000));
    assert!(create(&def, "work", &alice, &values).is_err());
}

#[test]
fn grant_rules_bind_only_to_the_current_record_and_declared_privileges() {
    let mut def = definition();
    def["privileges"] = json!([{"name":"view","label":"View"}]);
    for supported in [
        "me.can(\"view\")",
        "me.can(\"view\", id)",
        "me.can(\"view\", record.id)",
        "author == me || me.can(\"view\")",
    ] {
        def["collections"][0]["see"] = json!(supported);
        validate(&def).unwrap();
    }
    let v = json!({"title":"T"});
    let manager = Actor {
        manager: true,
        owner: true,
        name: "bob".into(),
        ..Default::default()
    };
    let bound = manager.for_record("one");
    assert!(visible(&def, "work", &bound, "alice", &v).is_none());
    def["collections"][0]["see"] = json!("!me.can(\"view\")");
    assert!(visible(&def, "work", &manager, "alice", &v).is_none());
    assert!(visible(&def, "work", &bound, "alice", &v).is_some());

    for bad in [
        "true || me.can(\"other\")",
        "!me.can(\"view\", title)",
        "me.can(\"view\", \"other\")",
        "me.can(\"view\",old.id)",
        "me.can(\"view\", id, id)",
        "me.can(\"view\", record.title)",
        "me.can(\"view\", me)",
        "me.can(title)",
    ] {
        def["collections"][0]["see"] = json!(bad);
        assert!(validate(&def).is_err(), "{bad}");
        assert!(
            visible(&def, "work", &bound, "alice", &v).is_none(),
            "{bad}"
        );
    }
    def["collections"][0]["see"] = json!(["me.can(\"view\")"; 8].join(" || "));
    validate(&def).unwrap();
    def["collections"][0]["see"] = json!(["me.can(\"view\")"; 9].join(" || "));
    assert!(validate(&def).is_err());
    def["collections"][0]["see"] = json!("true");
    def["collections"][0]["create"] = json!("!me.can(\"view\")");
    assert!(validate(&def).is_err());
    def["collections"][0]["create"] = json!("true");
    def["collections"][0]["see_fields"] = json!([{"fields":["score"],"rule":"me.can(\"view\")"}]);
    assert!(create(&def, "work", &manager, &v).is_ok());
    assert!(create(&def, "work", &manager, &json!({"title":"T","score":3})).is_err());
    def["signals"] =
        json!([{"name":"hand","fields":[],"send":"true","receive":"!me.can(\"view\")"}]);
    assert!(validate(&def).is_err());
}

#[test]
fn direct_privileges_are_unique_bounded_and_cannot_be_removed() {
    let mut def = definition();
    def["privileges"] = json!([{"name":"view"}]);
    validate(&def).unwrap();
    let mut injected = def.clone();
    injected["grants"] = json!([{"scope":"one","who":"u:bob","priv":"view"}]);
    assert!(validate(&injected).is_err());
    let mut later = def.clone();
    later["version"] = json!("2.0.0");
    later["privileges"] = json!([]);
    validate(&later).unwrap();
    assert!(upgrade(&def, &later).is_err());
    for bad in [
        json!([{"name":"view"},{"name":"view"}]),
        json!([{"name":"role:Editor"}]),
        json!([{"name":"*"}]),
        json!([{"name":"view","implies":["edit"]}]),
        json!([{"name":"view","may_grant":["edit"]}]),
        json!([{"name":"view","can_regrant":true}]),
        Value::Array((0..33).map(|i| json!({"name":format!("p{i}")})).collect()),
    ] {
        def["privileges"] = bad;
        assert!(validate(&def).is_err());
    }
}

#[test]
fn thread_definitions_accept_only_the_enforced_reply_rules() {
    let mut def = definition();
    for rule in ["true", "false", "me.admin", "author == me"] {
        def["collections"][0]["thread"] = json!({"reply":rule});
        validate(&def).unwrap();
    }
    for bad in [
        json!(null),
        json!({}),
        json!({"reply":true}),
        json!({"reply":"true || me.admin"}),
        json!({"reply":"me.owner"}),
        json!({"reply":"true","other":"false"}),
    ] {
        def["collections"][0]["thread"] = bad;
        assert!(validate(&def).is_err());
    }
}
