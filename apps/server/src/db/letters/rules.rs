//! A recipient's ordered rules run in the same transaction as a new, accepted delivery.

use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::Db;

const MAX_RULES: usize = 32;
const MAX_PATTERN: usize = 200;

/// The property of an incoming Letter to compare with the rule pattern.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LetterRuleField {
    Sender,
    To,
    Domain,
    Remote,
    HasFiles,
    Subject,
    Body,
}

/// What to change on the recipient's copy when a rule matches.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LetterRuleAction {
    Archive,
    Mute,
    Pin,
    MarkRead,
    Label,
}

/// A condition and an action for newly delivered plain Letters.
#[derive(Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterRule {
    /// Sender and domain match exactly. Subject and body match part of the text.
    pub field: LetterRuleField,
    /// Case-insensitive plain text, up to 200 characters. For remote and has_files, yes or no.
    pub pattern: String,
    /// Change only the incoming recipient's copy.
    pub action: LetterRuleAction,
    /// For the label action, the recipient's private label name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub label: Option<String>,
    /// Stop after this rule matches.
    pub stop: bool,
    /// Turn this rule off without losing its position.
    pub enabled: bool,
}

/// The recipient's ordered filters for accepted, unsealed messages.
#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterRules {
    /// Up to 32 rules, in the order to apply them.
    pub rules: Vec<LetterRule>,
}

#[derive(Default)]
struct Matches<'a> {
    actions: Vec<LetterRuleAction>,
    labels: Vec<&'a str>,
}

fn plain(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}

impl LetterRules {
    pub(crate) fn validate(&mut self) -> bool {
        self.rules.len() <= MAX_RULES
            && self.rules.iter_mut().all(|rule| {
                rule.pattern = rule.pattern.trim().to_owned();
                if matches!(
                    rule.field,
                    LetterRuleField::Remote | LetterRuleField::HasFiles
                ) && !matches!(rule.pattern.as_str(), "yes" | "no")
                {
                    return false;
                }
                if rule.action == LetterRuleAction::Label {
                    let Some(label) = &mut rule.label else {
                        return false;
                    };
                    *label = label.trim().to_owned();
                    if !plain(label, 64) {
                        return false;
                    }
                } else {
                    rule.label = None;
                }
                plain(&rule.pattern, MAX_PATTERN)
            })
    }

    fn matches(
        &self,
        from: &str,
        subject: &str,
        body: &str,
        to: &[String],
        has_files: bool,
    ) -> Matches<'_> {
        let sender = from.to_lowercase();
        let domain = sender.rsplit_once('@').map(|(_, host)| host);
        let mut subject_text = None;
        let mut body_text = None;
        let mut result = Matches::default();
        for rule in self.rules.iter().filter(|rule| rule.enabled) {
            let pattern = rule.pattern.to_lowercase();
            let matches = match rule.field {
                LetterRuleField::Sender => sender == pattern,
                LetterRuleField::To => to.iter().any(|address| {
                    let address = address.to_lowercase();
                    if let Some(host) = domain
                        && !address.contains('@')
                    {
                        pattern == format!("{address}@{host}")
                    } else {
                        pattern == address
                    }
                }),
                LetterRuleField::Domain => domain == Some(&pattern),
                LetterRuleField::Remote => domain.is_some() == (pattern == "yes"),
                LetterRuleField::HasFiles => has_files == (pattern == "yes"),
                LetterRuleField::Subject => subject_text
                    .get_or_insert_with(|| subject.to_lowercase())
                    .contains(&pattern),
                LetterRuleField::Body => body_text
                    .get_or_insert_with(|| body.to_lowercase())
                    .contains(&pattern),
            };
            if matches {
                if !result.actions.contains(&rule.action) {
                    result.actions.push(rule.action);
                }
                if let Some(label) = rule.label.as_deref()
                    && !result.labels.contains(&label)
                {
                    result.labels.push(label);
                }
                if rule.stop {
                    break;
                }
            }
        }
        result
    }
}

fn decode(text: &str) -> Option<LetterRules> {
    let mut value: LetterRules = serde_json::from_str(text).ok()?;
    value.validate().then_some(value)
}

pub async fn get(db: &Db, username: &str) -> sqlx::Result<LetterRules> {
    let data = sqlx::query_scalar::<_, String>("SELECT rules FROM letter_rules WHERE username=$1")
        .bind(username)
        .fetch_optional(db)
        .await?;
    Ok(data.as_deref().and_then(decode).unwrap_or_default())
}

pub async fn save(db: &Db, username: &str, rules: &LetterRules) -> sqlx::Result<()> {
    if rules.rules.is_empty() {
        sqlx::query("DELETE FROM letter_rules WHERE username=$1")
            .bind(username)
            .execute(db)
            .await?;
    } else {
        let data =
            serde_json::to_string(rules).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        sqlx::query(
            "INSERT INTO letter_rules(username,rules) VALUES($1,$2)
                     ON CONFLICT(username) DO UPDATE SET rules=excluded.rules",
        )
        .bind(username)
        .bind(data)
        .execute(db)
        .await?;
    }
    Ok(())
}

// Only new inbound copies qualify. The sender, a duplicate delivery, a pending request,
// a trashed copy and any sealed content must bypass these rules.
pub(super) async fn apply(
    tx: &mut AnyConnection,
    username: &str,
    cid: &str,
    id: &str,
    from: &str,
) -> sqlx::Result<()> {
    let row = sqlx::query(
        "SELECT r.rules, o.subject, o.body, o.core, o.ts FROM letter_rules r
           JOIN letter_threads t ON t.username=r.username AND t.cid=$2 AND t.folder IN ('inbox','archive')
           JOIN letter_objects o ON o.cid=t.cid AND o.id=$3
           WHERE r.username=$1 AND NOT EXISTS(SELECT 1 FROM letter_sealed WHERE id=$3)",
    )
    .bind(username)
    .bind(cid)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(()) };
    let Some(rules) = decode(&row.try_get::<String, _>("rules")?) else {
        return Ok(());
    };
    let subject: String = row.try_get("subject")?;
    let body: Option<String> = row.try_get("body")?;
    let envelope =
        if rules.rules.iter().any(|r| {
            r.enabled && matches!(r.field, LetterRuleField::To | LetterRuleField::HasFiles)
        }) {
            serde_json::from_slice::<super::WireCoreOwned>(&row.try_get::<Vec<u8>, _>("core")?).ok()
        } else {
            None
        };
    let Matches { actions, labels } = rules.matches(
        from,
        &subject,
        body.as_deref().unwrap_or_default(),
        envelope.as_ref().map_or(&[], |msg| msg.to.as_slice()),
        envelope.as_ref().is_some_and(|msg| !msg.files.is_empty()),
    );
    if actions.is_empty() {
        return Ok(());
    }
    for label in labels {
        sqlx::query(
            "INSERT INTO letter_labels(username,name,color,created_at) VALUES($1,$2,'',$3)
             ON CONFLICT(username,name) DO NOTHING",
        )
        .bind(username)
        .bind(label)
        .bind(row.try_get::<i64, _>("ts")?)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO letter_thread_labels(username,cid,label_id)
             SELECT $1,$2,id FROM letter_labels WHERE username=$1 AND name=$3
             ON CONFLICT(username,cid,label_id) DO NOTHING",
        )
        .bind(username)
        .bind(cid)
        .bind(label)
        .execute(&mut *tx)
        .await?;
    }
    let read = actions.contains(&LetterRuleAction::MarkRead);
    if read {
        sqlx::query("UPDATE letter_box SET is_read=1 WHERE username=$1 AND cid=$2 AND id=$3")
            .bind(username)
            .bind(cid)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE letter_threads SET
        pinned=CASE WHEN $3=1 THEN 1 ELSE pinned END,
        muted=CASE WHEN $4=1 THEN 1 ELSE muted END,
        folder=CASE WHEN $5=1 THEN 'archive' ELSE folder END,
        unread=CASE WHEN $6=1 AND unread>0 THEN unread-1 ELSE unread END
        WHERE username=$1 AND cid=$2",
    )
    .bind(username)
    .bind(cid)
    .bind(i64::from(actions.contains(&LetterRuleAction::Pin)))
    .bind(i64::from(actions.contains(&LetterRuleAction::Mute)))
    .bind(i64::from(actions.contains(&LetterRuleAction::Archive)))
    .bind(i64::from(read))
    .execute(tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use LetterRuleAction::*;
    use LetterRuleField::*;

    fn rule(
        field: LetterRuleField,
        pattern: &str,
        action: LetterRuleAction,
        stop: bool,
    ) -> LetterRule {
        LetterRule {
            field,
            pattern: pattern.into(),
            action,
            label: None,
            stop,
            enabled: true,
        }
    }

    #[test]
    fn enabled_rules_run_in_order_once_and_stop_only_on_a_match() {
        let mut doc = LetterRules {
            rules: vec![
                rule(Domain, "elsewhere.test", Archive, true),
                rule(Domain, "domain.test", Pin, false),
                rule(Sender, "a@domain.test", Pin, false),
                rule(Body, "GRÜN", Mute, true),
                rule(Subject, "trip", MarkRead, false),
            ],
        };
        assert!(doc.validate());
        assert_eq!(
            doc.matches("a@Domain.test", "Trip", "Grün", &[], false)
                .actions,
            [Pin, Mute]
        );
        doc.rules[3].enabled = false;
        assert_eq!(
            doc.matches("a@Domain.test", "Trip", "Grün", &[], false)
                .actions,
            [Pin, MarkRead]
        );
        assert_eq!(
            doc.matches("a@sub.domain.test", "Trip", "", &[], false)
                .actions,
            [MarkRead]
        );
        doc.rules[0].pattern = " ".into();
        assert!(!doc.validate());
        doc.rules[0].pattern = "a".repeat(MAX_PATTERN + 1);
        assert!(!doc.validate());
        doc.rules = (0..=MAX_RULES)
            .map(|_| rule(Subject, "x", Pin, false))
            .collect();
        assert!(!doc.validate());
    }

    #[test]
    fn recipient_file_and_origin_conditions_are_checked_against_visible_fields() {
        let mut rules = LetterRules {
            rules: vec![
                rule(To, "bob@domain.test", Pin, false),
                rule(HasFiles, "yes", MarkRead, false),
                rule(Remote, "no", Mute, false),
            ],
        };
        assert!(rules.validate());
        let to = ["Bob".into()];
        assert_eq!(
            rules
                .matches("alice@domain.test", "", "", &to, true)
                .actions,
            [Pin, MarkRead]
        );
        assert_eq!(rules.matches("alice", "", "", &to, false).actions, [Mute]);
        rules.rules[1].pattern = "maybe".into();
        assert!(!rules.validate());
    }

    #[tokio::test]
    async fn private_labels_do_not_split_a_page_or_apply_to_a_request() {
        use super::super::{SendInput, create, list};
        for (state, handle) in crate::api::test_util::each_db("letter_rule_labels").await {
            let db = &state.db;
            for name in ["alice", "bob", "carol"] {
                crate::db::NewUser::plain(name).add(db).await;
            }
            sqlx::query("INSERT INTO privacy(username,letters) VALUES('carol','known') ON CONFLICT(username) DO UPDATE SET letters='known'")
                .execute(db).await.unwrap();
            let mut rules = LetterRules {
                rules: ["Work", " Planning ", "Work"]
                    .into_iter()
                    .map(|label| LetterRule {
                        label: Some(label.into()),
                        ..rule(To, "Bob", Label, false)
                    })
                    .collect(),
            };
            assert!(rules.validate());
            for name in ["bob", "carol"] {
                save(db, name, &rules).await.unwrap();
            }
            let input = SendInput {
                to: vec!["bob".into(), "carol".into()],
                cc: vec![],
                bcc: vec![],
                subject: "Trip".into(),
                body: "Wake".into(),
                files: vec![],
            };
            let one = create(db, "alice", &input, None, 1).await.unwrap();
            let two = create(db, "alice", &input, None, 2).await.unwrap();
            for (offset, cid) in [(0, two.cid), (1, one.cid)] {
                let page = list(db, "bob", None, 1, offset, 3).await.unwrap();
                assert_eq!(page.len(), 1);
                assert_eq!(page[0].cid, cid);
                assert_eq!(page[0].labels, ["Planning", "Work"]);
            }
            for (name, folder) in [("alice", "sent"), ("carol", "requests")] {
                let page = list(db, name, Some(folder), 10, 0, 3).await.unwrap();
                assert_eq!(page.len(), 2);
                assert!(page.iter().all(|letter| letter.labels.is_empty()));
            }
            handle.done(state).await;
        }
    }

    #[tokio::test]
    async fn rules_change_new_deliveries_without_marking_older_messages_read() {
        use super::super::{SendInput, create, thread};
        use crate::api::test_util::{done, temp_state};
        let (state, path) = temp_state("letter_rules").await;
        let db = &state.db;
        for name in ["alice", "bob"] {
            crate::db::NewUser::plain(name).add(db).await;
        }
        let mut input = SendInput {
            to: vec!["bob".into()],
            cc: vec![],
            bcc: vec![],
            subject: "Trip".into(),
            body: "Wake".into(),
            files: vec![],
        };
        let root = create(db, "alice", &input, None, 1).await.unwrap();
        let rules = LetterRules {
            rules: vec![
                rule(Sender, "alice", Archive, false),
                rule(Subject, "trip", Pin, false),
                rule(Body, "quiet", Mute, false),
                rule(Body, "quiet", MarkRead, false),
            ],
        };
        save(db, "bob", &rules).await.unwrap();
        assert_eq!(get(db, "bob").await.unwrap().rules.len(), 4);
        assert!(get(db, "alice").await.unwrap().rules.is_empty());
        input.body = "Quiet".into();
        for _ in 0..2 {
            create(db, "alice", &input, Some(&root.id), 2)
                .await
                .unwrap();
        }
        let view = thread(db, "bob", &root.cid, 3).await.unwrap().unwrap();
        assert_eq!(view.unread, 1);
        assert_eq!(view.folder, "archive");
        assert!(view.muted && view.pinned && !view.messages[0].read && view.messages[1].read);
        let author = thread(db, "alice", &root.cid, 3).await.unwrap().unwrap();
        assert_eq!(author.folder, "inbox");
        assert!(!author.muted && !author.pinned);
        save(db, "bob", &LetterRules::default()).await.unwrap();
        assert!(get(db, "bob").await.unwrap().rules.is_empty());
        done(state, path).await;
    }
}
