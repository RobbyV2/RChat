//! Voluntary disclosure of a held sealed object. Trust the stored core and
//! re-open it here. Never accept the reporter's rendering of its text.
use super::*;
use crate::api::access::letters::resolve_letter;
use crate::db;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_crypto::{
    aead::{self, Aead},
    hash::{self, Hash},
    kdf,
};
use rchat_fed::pb::{LetterCore, SealedContent};
use sqlx::Row;
use subtle::ConstantTimeEq;

/// Evidence and disclosure choices for a report about a sealed Letter.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterReportReq {
    /// Exact held LetterCore, base64url.
    pub core: String,
    /// Voluntarily disclosed content key for this object, base64url.
    pub key: String,
    /// Explanation for the moderators handling the report.
    pub note: String,
    /// Optional reason category for the report.
    #[serde(default)]
    pub reason: Option<String>,
    /// Ask this instance to send the report to the author's instance.
    #[serde(default)]
    pub forward: bool,
    /// Which messages to include when forwarding the report.
    #[serde(default)]
    pub scope: ForwardScope,
    /// Also share the reporter's note with the other instance when forwarding.
    #[serde(default)]
    pub include_note: bool,
}

fn open_payload<M: Message + Default>(sealed: &[u8], k: &[u8; 32]) -> Option<M> {
    let enc = kdf::hkdf(Hash::Sha512, k, &[], b"rchat-letter-enc1", 32).ok()?;
    let (nonce, ct) = sealed.split_at_checked(12)?;
    let plain = aead::open(
        Aead::Aes256Gcm,
        enc.as_slice().try_into().ok()?,
        nonce,
        &[],
        ct,
    )
    .ok()?;
    M::decode(plain.as_slice()).ok()
}

pub(crate) fn reveal(core: &LetterCore, k: &[u8; 32]) -> Option<SealedContent> {
    let mac = hash::hmac(Hash::Sha512, k, &[b"rchat-letter-kc1"]);
    if !bool::from(mac[..32].ct_eq(&core.kc)) {
        return None;
    }
    let content: SealedContent = open_payload(&core.sealed, k)?;
    (content.subject.chars().count() <= 200 && content.body.chars().count() <= 20000)
        .then_some(content)
}

/// The caller has already checked the target's commitment to this same key.
pub(crate) fn reveal_annotation(
    sealed: &[u8],
    k: &[u8; 32],
) -> Option<rchat_fed::pb::SealedAnnotation> {
    open_payload(sealed, k)
}

/// Disclose a sealed Letter to instance moderators
///
/// The reporter provides the message key so this instance can verify and
/// open the held message. Forwarding evidence to another instance is optional.
#[utoipa::path(post,path="/api/v1/letters/{cid}/messages/{id}/report",tag="Letters",operation_id="letters_report_sealed",
    params(("cid"=String,Path,description="Letter id"),("id"=String,Path,description="Held object")),
    request_body=LetterReportReq,responses((status=200,description="Report filed",body=Created),
    (status=400,description="The commitment or encrypted content did not verify",body=ApiErrorBody),
    (status=404,description="Message unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn report(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((cid, id)): Path<(String, String)>,
    Json(req): Json<LetterReportReq>,
) -> Result<Json<Created>, ApiError> {
    let switches = ReportKind::Instance
        .switches(&state.db, &user.username)
        .await?;
    let dest = ReportKind::Instance.destination(&switches)?;
    resolve_letter(&state.db, &user.username, &cid)
        .await?
        .require_message(&state.db, &id)
        .await?;
    let row=sqlx::query("SELECT o.core,o.seal,o.local_author FROM letter_objects o JOIN letter_sealed s ON s.id=o.id
        JOIN letter_box b ON b.id=o.id AND b.cid=o.cid WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.hidden=0 AND b.mod_removed=0")
        .bind(&user.username).bind(&cid).bind(&id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let bad = || invalid("key", "This Letter could not be verified.");
    let raw: Vec<u8> = row.try_get("core")?;
    if req.core != B64.encode(&raw) || db::letters::content_id(&raw) != id {
        return Err(bad());
    }
    let core = LetterCore::decode(raw.as_slice()).map_err(|_| bad())?;
    let key: [u8; 32] = B64
        .decode(&req.key)
        .map_err(|_| bad())?
        .try_into()
        .map_err(|_| bad())?;
    let opened = reveal(&core, &key).ok_or_else(bad)?;
    let target_user: Option<String> = row.try_get("local_author")?;
    if target_user.as_ref() == Some(&user.username) {
        return Err(invalid("target", SELF_REPORT));
    }
    let author = target_user.as_deref().unwrap_or(&core.author);
    let name = SnapUser::named(author, author);
    let evidence = json!({"letter":id,"core":req.core,"key":req.key,"seal":B64.encode(row.try_get::<Vec<u8>,_>("seal")?)});
    let placed = Placed {
        base: Base::Message,
        target_kind: "message",
        target_key: format!("u:{author}"),
        target_user,
        application_id: None,
        server: None,
        message_id: None,
        channel_id: None,
        channel_private: false,
        dm_id: None,
        role: None,
        snapshot: Snapshot {
            message: Some(snapshot::SnapMessage {
                id: 0,
                author: Some(name),
                webhook: None,
                kind: "letter".into(),
                content: format!("Sealed letter {id}\n{}\n{}", opened.subject, opened.body),
                created_at: core.ts,
                edited_at: None,
                thread_root_id: None,
                file: None,
                franked: None,
            }),
            ..Snapshot::default()
        },
        franking: Some(evidence.to_string()),
        source: None,
    };
    let note = req.note.trim();
    if note.is_empty() || note.chars().count() > NOTE_MAX {
        return Err(invalid(
            "note",
            "Describe the issue in 1 to 1000 characters.",
        ));
    }
    let policy = Policy::cached(&state.db).await;
    let forms = &policy.report_forms;
    let form = forms
        .find("message")
        .filter(|f| f.enabled && f.base == Base::Message)
        .ok_or_else(not_found)?;
    let (answers, answered) = kept_answers(forms, form, Vec::new(), Some(note))?;
    let (reason, label) = reason_of(
        form,
        Some(req.reason.as_deref().unwrap_or("other")),
        &answers,
    )?;
    let forward = if req.forward {
        if placed.target_user.is_some() {
            return Err(invalid("forward", "This target is local."));
        }
        // A shared ancestor's key can travel only if its id is also selected
        // from this reporter's visible messages by the same remote author.
        let mut keys = vec![rchat_fed::pb::ShareKey {
            id: id.clone(),
            key: key.to_vec(),
        }];
        if matches!(req.scope, ForwardScope::Earlier) {
            keys.extend(opened.keys);
        }
        Some(
            Source::Letter {
                subject: core.author,
                cid,
                id,
                keys,
            }
            .prepare(
                &state,
                &user.username,
                req.scope,
                &reason,
                req.include_note.then_some(note),
            )
            .await?,
        )
    } else {
        None
    };
    let row = store::NewReport {
        dest,
        forward,
        placed: &placed,
        reporter: store::Reporter::User(&user.username),
        form: &form.id,
        form_label: &form.label,
        form_rev: forms.rev,
        reason: &reason,
        reason_label: label.as_deref(),
        note: (!answered).then_some(note),
        answers: &answers,
    };
    let class = Class::Abuse {
        target_key: &placed.target_key,
    };
    file(&state, row, class, state.clock.unix())
        .await?
        .map(Json)
        .ok_or_else(over_limit)
}
