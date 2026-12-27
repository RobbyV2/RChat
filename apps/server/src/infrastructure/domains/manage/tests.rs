use super::*;
use crate::api::{
    auth::hash_password,
    reauth::Session,
    test_util::{done, temp_state},
};
use crate::infrastructure::domains::{Domains, verify};
use crate::{clock::Clock, db, instance::Instance};
use serde_json::Value;

pub(in crate::infrastructure::domains) async fn fixture(
    name: &str,
) -> (AppState, Session, std::path::PathBuf) {
    let (mut state, path) = temp_state(name).await;
    state.clock = Clock::fixed(db::now());
    state.instance = Instance::ephemeral_at("https://chat.example");
    let hash = hash_password("test-password").await.unwrap();
    db::NewUser::plain("owner")
        .admin(true)
        .hash(&hash)
        .add(&state.db)
        .await;
    let token = crate::identity::random_id();
    let created_at = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'owner',$2)")
        .bind(db::secret_key(&token))
        .bind(created_at)
        .execute(&state.db)
        .await
        .unwrap();
    state.domains = Domains::load(&state, Some("school.example")).await.unwrap();
    let user = db::get_user(&state.db, "owner").await.unwrap().unwrap();
    (
        state,
        Session {
            user,
            token,
            created_at,
        },
        path,
    )
}

fn body<T: serde::de::DeserializeOwned>(json: Value) -> Result<Json<T>, JsonRejection> {
    Ok(Json(serde_json::from_value(json).unwrap()))
}

fn proof() -> Value {
    json!({"password":"test-password"})
}

#[test]
fn edit_confirmation_binds_cap_selection_and_distinguishes_clearing_from_omission() {
    let mut body = json!({"label":" Readers ","listed":false,"reauth":proof()});
    let target = |body: &Value| {
        serde_json::from_value::<DomainEdit>(body.clone())
            .unwrap()
            .target(42)
    };
    assert_eq!(target(&body), json!(["edit", "42", " Readers ", false]));
    body["cap_profile"] = json!(7);
    assert_eq!(target(&body), json!(["edit", "42", " Readers ", false, 7]));
    body["cap_profile"] = Value::Null;
    assert_eq!(
        target(&body),
        json!(["edit", "42", " Readers ", false, null])
    );
    body["cap_profile"] = json!("7");
    assert!(serde_json::from_value::<DomainEdit>(body).is_err());
}

#[tokio::test]
async fn cap_edits_are_confirmed_validated_audited_and_apply_to_existing_sessions() {
    use crate::api::{access_profiles, user_for_token};
    use crate::infrastructure::domains::{SocketDomain, admin::admin_domain};
    use rchat_access_policy::Switch;
    let (state, owner, path) = fixture("domain_cap_edit").await;
    let alias: i64 = sqlx::query_scalar("SELECT id FROM site_domains WHERE host='school.example'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    let cap: i64 = sqlx::query_scalar(
        "INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('Students','students',1,1) RETURNING id",
    ).fetch_one(&state.db).await.unwrap();
    let archived: i64 = sqlx::query_scalar(
        "INSERT INTO profiles(name,name_key,created_at,updated_at,archived_at) VALUES('Old','old',1,1,2) RETURNING id",
    ).fetch_one(&state.db).await.unwrap();
    sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,'calls','false')")
        .bind(cap)
        .execute(&state.db)
        .await
        .unwrap();
    let key = db::secret_key("school-session");
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'owner',$2)")
        .bind(&key)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO domain_sessions(token,domain_id) VALUES($1,$2)")
        .bind(&key)
        .bind(alias)
        .execute(&state.db)
        .await
        .unwrap();
    let allowed = async || {
        SocketDomain::capture(&state)
            .run(async {
                let user = user_for_token(&state, "school-session")
                    .await
                    .unwrap()
                    .unwrap();
                access_profiles::enabled(&state.db, &user.username, Switch::Calls, true)
                    .await
                    .unwrap()
            })
            .await
    };
    let edit = |fields| {
        state.clock.advance(4);
        admin_edit_domain(
            State(state.clone()),
            AuthedSession(owner.clone()),
            Path(alias),
            body(fields),
        )
    };
    let unauthenticated = edit(json!({"cap_profile":cap, "reauth":{"fresh_session":true}}))
        .await
        .unwrap_err();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    assert!(allowed().await);
    let Json(saved) = edit(json!({"cap_profile":cap, "reauth":proof()}))
        .await
        .unwrap();
    assert_eq!(saved.signed_out, 0);
    assert!(!allowed().await);
    let archive = access_profiles::admin_profile_archive(
        State(state.clone()),
        crate::api::Authed(owner.user.clone()),
        Path(cap),
    )
    .await;
    assert_eq!(archive.err().unwrap().status(), StatusCode::CONFLICT);
    let denied = edit(json!({"cap_profile":archived, "label":"Invalid", "reauth":proof()}))
        .await
        .unwrap_err();
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        denied.reason().unwrap().field.as_deref(),
        Some("cap_profile")
    );
    let _ = edit(json!({"listed":false,"reauth":proof()}))
        .await
        .unwrap();
    let Json(entry) = admin_domain(
        State(state.clone()),
        AuthedSession(owner.clone()),
        Path(alias),
    )
    .await
    .unwrap();
    let entry = json!(entry);
    assert_eq!(entry["cap_profile"], "Students");
    assert_eq!(entry["cap_profile_id"], cap);
    assert_eq!(entry["listed"], false);
    assert!(entry["label"].is_null());
    assert!(!allowed().await);
    let _ = edit(json!({"cap_profile":null, "reauth":proof()}))
        .await
        .unwrap();
    assert!(allowed().await);
    let rows = sqlx::query_scalar::<_,String>(
        "SELECT detail FROM instance_audit WHERE actor='owner' AND action='domain.change' ORDER BY id",
    ).fetch_all(&state.db).await.unwrap();
    let audit: Vec<Value> = rows
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(audit.len(), 3);
    assert_eq!(audit[0]["cap_profile_id"], cap);
    assert!(audit[1].get("cap_profile_id").is_none());
    assert_eq!(audit[2]["previous_cap_profile_id"], cap);
    assert_eq!(audit[2].get("cap_profile_id"), Some(&Value::Null));
    sqlx::query("UPDATE site_domains SET source='file',config_key='school' WHERE id=$1")
        .bind(alias)
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        edit(json!({"cap_profile":cap, "reauth":proof()}))
            .await
            .unwrap_err()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(allowed().await);
    done(state, path).await;
}

#[test]
fn a_browser_cannot_supply_activation_or_verification_inputs() {
    for extra in [
        "source",
        "verified_at",
        "state",
        "is_primary",
        "force",
        "port",
        "addresses_at",
    ] {
        let mut add = json!({"host":"school.example","reauth":proof()});
        add[extra] = json!("active");
        assert!(serde_json::from_value::<DomainAdd>(add).is_err());
    }
    assert!(
        serde_json::from_value::<DomainEdit>(json!({"host":"new.example","reauth":proof()}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<verify::DomainCheckRequest>(
            json!({"url":"https://new.example/","reauth":proof()})
        )
        .is_err()
    );
    assert_eq!(label("  ").unwrap(), None);
    assert!(label("bad\nlabel").is_err());
}

#[tokio::test]
async fn pending_requires_real_confirmation_and_cannot_be_checked_or_activated() {
    let (state, owner, path) = fixture("domain_pending").await;
    let add = |session, proof| {
        admin_add_domain(
            State(state.clone()),
            AuthedSession(session),
            body(json!({
                "host":"Readers.Example.:8443","label":" Readers ","reauth":proof
            })),
        )
    };
    let mut other = owner.clone();
    other.token = "not-a-session".into();
    assert_eq!(
        add(other, proof()).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        add(owner.clone(), json!({"fresh_session":true}))
            .await
            .unwrap_err()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    state.clock.advance(4);
    let Json(added) = add(owner.clone(), proof()).await.unwrap();
    assert_eq!(added.state, "pending");
    assert!(
        !state
            .instance
            .serves(&url::Url::parse("https://readers.example:8443").unwrap())
    );
    let row: (String, i64, String, i64) =
        sqlx::query_as("SELECT host,port,label,listed FROM site_domains WHERE id=$1")
            .bind(added.id)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(
        row,
        ("readers.example".to_owned(), 8443, "Readers".to_owned(), 1)
    );
    state.clock.advance(4);
    assert_eq!(
        add(owner.clone(), proof()).await.unwrap_err().status(),
        StatusCode::CONFLICT
    );
    state.clock.advance(4);
    let Json(edit) = admin_edit_domain(
        State(state.clone()),
        AuthedSession(owner.clone()),
        Path(added.id),
        body(json!({"label":"","listed":false,"reauth":proof()})),
    )
    .await
    .unwrap();
    assert_eq!(edit.state, "pending");
    let row: (Option<String>, i64) =
        sqlx::query_as("SELECT label,listed FROM site_domains WHERE id=$1")
            .bind(added.id)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(row, (None, 0));
    let audit: i64=sqlx::query_scalar("SELECT COUNT(*) FROM instance_audit WHERE actor='owner' AND action IN ('domain.add','domain.change')")
        .fetch_one(&state.db).await.unwrap();
    assert_eq!(audit, 2);
    state.clock.advance(4);
    let approval = Approval::confirm(
        &state,
        owner,
        serde_json::from_value(proof()).unwrap(),
        ("edit", added.id.to_string(), "changed", true),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE users SET is_site_admin=0 WHERE username='owner'")
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        approval.writer(&state).await.err().unwrap().status(),
        StatusCode::NOT_FOUND
    );
    done(state, path).await;
}

#[tokio::test]
async fn retirement_ends_only_the_selected_sessions_and_survives_env_reseeding() {
    let (state, owner, path) = fixture("domain_retire").await;
    let alias =
        sqlx::query_scalar::<_, i64>("SELECT id FROM site_domains WHERE host='school.example'")
            .fetch_one(&state.db)
            .await
            .unwrap();
    let primary = sqlx::query_scalar::<_, i64>("SELECT id FROM site_domains WHERE is_primary=1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES('h:alias','owner',1)")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO domain_sessions(token,domain_id) VALUES('h:alias',$1)")
        .bind(alias)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE site_domains SET verified_at=1,addresses_at=1 WHERE id=$1")
        .bind(alias)
        .execute(&state.db)
        .await
        .unwrap();
    let disable = |id, action: &str| {
        admin_disable_domain(
            State(state.clone()),
            AuthedSession(owner.clone()),
            Path(id),
            body(json!({"reauth":proof(),"sessions":action})),
        )
    };
    assert_eq!(
        disable(alias, "move").await.unwrap_err().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        disable(primary, "sign_out").await.unwrap_err().status(),
        StatusCode::CONFLICT
    );
    state.clock.advance(4);
    let Json(done_alias) = disable(alias, "sign_out").await.unwrap();
    assert_eq!(done_alias.signed_out, 1);
    assert_eq!(done_alias.state, "disabled");
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT token FROM tokens WHERE username='owner'")
            .fetch_all(&state.db)
            .await
            .unwrap(),
        [db::secret_key(&owner.token)]
    );
    Domains::load(&state, Some("school.example")).await.unwrap();
    let kept: (String, Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT state,verified_at,addresses_at FROM site_domains WHERE id=$1")
            .bind(alias)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(kept, ("disabled".to_owned(), None, None));
    done(state, path).await;
}

#[tokio::test]
async fn an_env_reactivation_or_new_primary_never_inherits_address_proofs() {
    let (mut state, path) = temp_state("domain_recheck_config").await;
    state.instance = Instance::ephemeral_at("https://chat.example");
    state.domains = Domains::load(&state, Some("alias.example")).await.unwrap();
    sqlx::query("UPDATE site_domains SET verified_at=1,addresses_at=1,checked_at=1")
        .execute(&state.db)
        .await
        .unwrap();
    Domains::load(&state, Some("alias.example")).await.unwrap();
    let count = || {
        sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM site_domains WHERE verified_at IS NOT NULL OR addresses_at IS NOT NULL").fetch_one(&state.db)
    };
    assert_eq!(count().await.unwrap(), 2);
    Domains::load(&state, Some("")).await.unwrap();
    Domains::load(&state, Some("alias.example")).await.unwrap();
    assert_eq!(count().await.unwrap(), 1);
    state.instance = Instance::ephemeral_at("https://alias.example");
    Domains::load(&state, None).await.unwrap();
    assert_eq!(count().await.unwrap(), 0);
    done(state, path).await;
}
