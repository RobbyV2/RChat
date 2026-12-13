use serde_json::json;

use super::*;

async fn fixed(w: &mut World) {
    w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
}

/// A message of `who` in the general channel, written `ago` seconds before the world's time.
async fn old(w: &World, who: &str, ago: i64) -> i64 {
    let at = now(w.db()).await - ago;
    int(
        w.db(),
        &format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({}, '{who}', 'old', {at}) RETURNING id", w.general),
    )
    .await
}

async fn kept(w: &World, id: i64) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM messages WHERE id = {id}"),
    )
    .await
        == 1
}

fn admitted(who: &str, n: usize) -> Event {
    Event::new("member_admitted", format!("{who}:{n}")).about(who)
}

#[tokio::test]
async fn a_cleanup_deletes_what_its_owner_may_of_old_messages_and_logs_it_once() {
    for mut w in worlds("cleanup_older").await {
        fixed(&mut w).await;
        let managers = int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'managers', '#ffffff', {}, 4) RETURNING id", Perm::ManageChannels as i64)).await;
        exec(w.db(), &format!("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', {managers})")).await;
        let id = save(
            &w,
            Some("bob"),
            json!({
                "name": "Cleanup",
                "trigger": {"type": "member_admitted"},
                "actions": [{"aid": "c", "type": "delete_older", "channel": w.general, "age_seconds": 3600}]
            }),
        )
        .await;
        let carols = old(&w, "carol", 7200).await;
        let creators = old(&w, "alice", 7200).await;
        let fresh = old(&w, "carol", 60).await;
        let pinned = old(&w, "carol", 7200).await;
        exec(
            w.db(),
            &format!("UPDATE messages SET pinned_at = 1, pinned_by = 'alice' WHERE id = {pinned}"),
        )
        .await;
        let reply = old(&w, "carol", 7200).await;
        exec(
            w.db(),
            &format!("UPDATE messages SET thread_root_id = {creators} WHERE id = {reply}"),
        )
        .await;
        let for_alice = old(&w, "@auto:99", 7200).await;
        exec(w.db(), &format!("INSERT INTO automation_posts(message_id, server, answers) VALUES({for_alice}, 'club', 'alice')")).await;
        let for_nobody = old(&w, "@auto:99", 7200).await;
        exec(
            w.db(),
            &format!(
                "INSERT INTO automation_posts(message_id, server) VALUES({for_nobody}, 'club')"
            ),
        )
        .await;
        let mut events = w.state.hub.subscribe();
        fire(&w, &admitted("carol", 0)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(
            !kept(&w, carols).await,
            "an old message of a member bob outranks goes"
        );
        assert!(
            kept(&w, creators).await,
            "the creator's stays: bob can't act on them"
        );
        assert!(kept(&w, fresh).await, "a recent one stays");
        assert!(kept(&w, pinned).await, "a pinned one stays");
        assert!(kept(&w, reply).await, "a thread reply stays");
        assert!(
            kept(&w, for_alice).await,
            "an automation's post that answers to the creator counts as theirs"
        );
        assert!(
            !kept(&w, for_nobody).await,
            "an automation's post that answers to nobody goes"
        );
        let (actor, automation, details) = audited(&w, "message.bulk_delete").await;
        assert_eq!(actor, Some(format!("@auto:{id}")));
        assert_eq!(automation, Some(id));
        assert_eq!(details["count"], json!(2));
        assert_eq!(
            details["authors"],
            json!([{"name": "@auto:99", "count": 1}, {"name": "carol", "count": 1}])
        );
        let mut told = None;
        while let Ok(ev) = events.try_recv() {
            if let WsEvent::MessagesDeleted {
                ids,
                at: crate::ws::At { channel_id, .. },
                ..
            } = ev
            {
                told = Some((ids, channel_id));
            }
        }
        assert_eq!(told, Some((vec![carols, for_nobody], Some(w.general))));
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!((outcome.as_str(), &detail["done"]), ("ok", &json!(["c"])));

        fire(&w, &admitted("carol", 1)).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM audit_log WHERE action = 'message.bulk_delete'"
            )
            .await,
            1,
            "nothing left that bob may delete: no second entry"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_cleanup_needs_manage_messages_in_the_channel() {
    for mut w in worlds("cleanup_channel_right").await {
        fixed(&mut w).await;
        let managers = int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'managers', '#ffffff', {}, 4) RETURNING id", Perm::ManageChannels as i64)).await;
        exec(w.db(), &format!("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', {managers})")).await;
        exec(w.db(), &format!("INSERT INTO channel_perms(channel_id, subject, allow, deny) VALUES({}, 'u:bob', 0, {})", w.general, Perm::DeleteMessages as i64)).await;
        let id = save(
            &w,
            Some("bob"),
            json!({
                "name": "Cleanup",
                "trigger": {"type": "member_admitted"},
                "actions": [{"aid": "c", "type": "delete_older", "channel": w.general, "age_seconds": 3600}]
            }),
        )
        .await;
        let carols = old(&w, "carol", 7200).await;
        fire(&w, &admitted("carol", 0)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(kept(&w, carols).await, "bob may not delete messages there");
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!(outcome, "skipped", "{detail}");
        w.done().await;
    }
}
