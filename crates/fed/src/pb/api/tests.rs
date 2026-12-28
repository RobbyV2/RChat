use super::*;

#[test]
fn browser_vectors_preserve_every_field_in_order() {
    let vectors: Vec<(String, String)> =
        serde_json::from_str(include_str!("../../../tests/vectors/api.json")).unwrap();
    for (body, bytes) in vectors {
        let wire = hex::decode(bytes).unwrap();
        assert_eq!(encode(body.as_bytes(), MAX_BYTES).unwrap(), wire);
        assert_eq!(decode(&wire, MAX_BYTES).unwrap(), body.as_bytes());
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(to_value(&from_value(&value).unwrap()).unwrap(), value);
    }
}

#[test]
fn refuse_ambiguous_or_lossy_documents() {
    for bad in [
        r#"{"a":{"b":1,"b":2}}"#,
        r#"{"a":1,"\u0061":2}"#,
        "18446744073709551616",
        "[] []",
    ] {
        assert!(encode(bad.as_bytes(), MAX_BYTES).is_none(), "{bad}");
    }
    for bytes in [
        "",
        "1200",
        "12021000",
        "1202180012021801", // missing, invalid null, two roots
        "120418011800",
        "1206080108011801",
        "12021802",             // overwritten oneof, name, noncanonical bool
        "0a01610a016112024800", // alias in name table
        "0a016112024802120408011800120408011801", // two fields with the same key
        "1202480112021800",
        "12024001120408011801", // unnamed field, named element
        "12024801120408011800", // unknown key
        "120640ffffffff0f",     // declared array length is not an allocation size
        "12033a01ff",
        "0a01ff12024800",         // invalid UTF-8
        "120931000000000000f07f", // infinity
    ] {
        assert!(
            decode(&hex::decode(bytes).unwrap(), MAX_BYTES).is_none(),
            "{bytes}"
        );
    }
}

#[test]
fn bound_wire_counts_depth_and_expansion_separately() {
    assert!(!check_wire(&[18, 0].repeat(MAX_NODES + 1)));
    assert!(!check_wire(&[10, 0].repeat(MAX_NAMES + 1)));
    let mut nested = [18, 2, 64, 1].repeat(MAX_DEPTH + 1);
    nested.extend([18, 2, 16, 1]);
    assert!(decode(&nested, MAX_BYTES).is_none());
    let nested = format!(
        "{}0{}",
        "[".repeat(MAX_DEPTH + 1),
        "]".repeat(MAX_DEPTH + 1)
    );
    assert!(encode(nested.as_bytes(), MAX_BYTES).is_none());

    let value = serde_json::json!(vec![
        serde_json::json!({"one name repeated across each record": 0});
        100
    ]);
    let wire = from_value(&value).unwrap().encode_to_vec();
    assert!(wire.len() < 1500);
    assert!(decode(&wire, 1500).is_none());
    assert_eq!(
        decode(&wire, MAX_BYTES).unwrap(),
        value.to_string().as_bytes()
    );
    assert!(encode(b"1", 1).is_none());
    assert!(decode(&[18, 2, 40, 1], 3).is_none());
    let escaped = from_value(&Value::String("\0".repeat(500)))
        .unwrap()
        .encode_to_vec();
    assert!(decode(&escaped, 1000).is_none());
}
