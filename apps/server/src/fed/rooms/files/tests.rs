use super::*;

#[test]
fn descriptor_binds_the_native_block_root_and_raw_digest() {
    let data = b"room attachment";
    let hash = Sha256::digest(data);
    let body = json!([{"name":"a.txt","mime":"text/plain","size":data.len(),"blocks":1,
        "h":blob_root_of(data.len() as u64,&hash),"sha256":hex::encode(hash)}]);
    let file = Attachment::parse(&body).unwrap();
    assert!(file.matches(&hash));
    assert!(!file.matches(&Sha256::digest(b"different")));
    assert!(!file.matches(&[]));
    assert!(Attachment::parse(&json!([])).is_err());
    assert!(Attachment::parse(&json!([body[0], body[0]])).is_err());
    for (key, value) in [
        ("sha256", json!("abc")),
        ("blocks", json!(0)),
        ("media_id", json!("local")),
        ("class", json!("account_picture")),
        ("h", json!("bad")),
    ] {
        let mut bad = body.clone();
        bad[0][key] = value;
        assert!(Attachment::parse(&bad).is_err());
    }
}
