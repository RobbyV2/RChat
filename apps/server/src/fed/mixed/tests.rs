use super::*;
use crate::{
    api::test_util::{done, temp_state},
    instance::Instance,
};
use pb::{LetterCore, LetterEntry, LetterKind, Via, letter_entry::Who};

fn message(state: &AppState, issuer: &str, previous: &[LetterObject], body: &str) -> LetterObject {
    let author = format!("alice@{}", state.instance.host(issuer));
    let uid = "registration".to_owned();
    let core = LetterCore {
        v: 1,
        kind: LetterKind::Message as i32,
        ts: state.clock.unix(),
        to: vec![LetterEntry {
            who: Some(Who::Acct("bob@reader.example".into())),
        }],
        cid: previous.first().map(|w| w.id.clone()).unwrap_or_default(),
        parent: previous.last().map(|w| w.id.clone()).unwrap_or_default(),
        salt: if previous.is_empty() {
            vec![1; 16]
        } else {
            vec![]
        },
        share: previous.iter().map(|w| w.id.clone()).collect(),
        parent_proof: previous
            .last()
            .map(|w| mixed::proof(&w.core, &author, &uid))
            .unwrap_or_default(),
        author: author.clone(),
        uid: uid.clone(),
        body: body.into(),
        ..Default::default()
    }
    .encode_to_vec();
    let id = letters::content_id(&core);
    let key = state.instance.keys.active();
    let body = SealBody {
        typ: "msg".into(),
        iss: issuer.into(),
        sub: author,
        uid,
        id: id.clone(),
    }
    .encode_to_vec();
    let sig = key
        .federation_signing_key()
        .sign(&[b"rchat-letter-seal2\0".as_slice(), &body].concat())
        .encode();
    LetterObject {
        id,
        core,
        seal: Seal {
            body,
            sig,
            kid: key.kid.clone(),
        }
        .encode_to_vec(),
        ..Default::default()
    }
}

#[tokio::test]
async fn verified_suffix_survives_a_third_host_gap_without_leaking_the_prefix() {
    let site = "https://writer.example";
    let (writer, a) = temp_state("mixed_gap_writer").await;
    let writer = writer.with_instance(Instance::ephemeral_at(site));
    let (reader, b) = temp_state("mixed_gap_reader").await;
    let reader = reader.with_instance(Instance::ephemeral_at("https://reader.example"));
    crate::fed::tests::introduce(&writer, &reader).await;
    db::NewUser::plain("bob").add(&reader.db).await;
    sqlx::query("INSERT INTO privacy(username,letters_remote) VALUES('bob','inbox') ON CONFLICT(username) DO UPDATE SET letters_remote='inbox'")
        .execute(&reader.db).await.unwrap();
    let origin = peers::origin("writer.example").unwrap();
    let mut items = vec![message(&writer, site, &[], "unverified prefix")];
    items.push(message(
        &writer,
        "https://unknown.example",
        &items,
        "untrusted earlier message",
    ));
    items.push(message(&writer, site, &items, "parent"));
    let direct = message(&writer, site, &items, "direct");
    let delivery = Delivery {
        to: "bob".into(),
        via: Via::To as i32,
        object: direct.id.clone(),
        wraps: vec![],
    };
    let mut req = DeliverRequest {
        rcpt: vec![delivery.clone()],
        objects: vec![direct.clone()],
        bundle: vec![3; 16],
        ..Default::default()
    };
    req.objects.extend(items.iter().cloned());
    validate(&reader, &origin, &req).await.unwrap();
    let mut bad = req.clone();
    bad.rcpt[0].via = Via::Bcc as i32;
    assert!(validate(&reader, &origin, &bad).await.is_err());
    bad = req.clone();
    bad.objects[0].seal[0] ^= 1;
    assert!(validate(&reader, &origin, &bad).await.is_err());
    bad = req.clone();
    bad.objects.pop();
    assert!(
        land(&reader, &origin, &bad, &delivery, &direct)
            .await
            .is_err()
    );
    land(&reader, &origin, &req, &delivery, &direct)
        .await
        .unwrap();
    let view = letters::thread(&reader.db, "bob", &items[0].id, reader.clock.unix())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view.messages.len(), 2);
    assert!(
        view.messages
            .iter()
            .all(|m| m.id == direct.id || m.id == items[2].id)
    );
    assert!(
        view.messages
            .iter()
            .any(|m| m.id == direct.id && m.mixed_gap == "unchecked")
    );
    done(reader, b).await;
    done(writer, a).await;
}
