//! A public composer may offer the joining person's own checklist. Only
//! signed setup documents from a current manager in readable, non-sensitive
//! channels can contribute. Neither role grants nor channel ids leave here.
use super::*;
use rchat_automation::{
    onboarding::{Part, When, assemble, read_part},
    panel::{Event, topo_order},
};
use rchat_p2p::{acl::rules::automation_manager_bits, server::seals::Order};

impl Replica {
    fn doc_event(&self, id: &str) -> Event {
        let ev = &self.events[id].wire["ev"];
        let parents = |ev: &Value| ids(&ev["prev"]).map(String::from).collect();
        let previous = |ev: &Value| ev["cprev"].as_str().map(String::from);
        let mut order = Order::new(parents(ev), previous(ev), vec!["auto".into(), "onb".into()]);
        while let Some(key) = order.request() {
            let prior = self.wire(&key).map(|w| &w["ev"]).unwrap_or(&Value::Null);
            order.visit(
                prior["t"].as_str(),
                prior["dev"] == ev["dev"],
                parents(prior),
                previous(prior),
            );
        }
        Event {
            id: id.into(),
            deps: order.finish(),
        }
    }

    pub async fn frame(&self, eval: &EvalPool, id: &str, now: i64) -> Result<Option<Value>, Local> {
        let Some(view) = &self.view else {
            return Ok(None);
        };
        let Some(mut frame) = view.frame(id) else {
            return Ok(None);
        };
        let s = &view.summary;
        let join = &s["joinMode"];
        if frame["mode"] != "public_chat"
            || frame["composer"] != true
            || join["listed"] != true
            || !matches!(join["mode"].as_str(), Some("name" | "password"))
        {
            return Ok(Some(frame));
        }
        let mut events = vec![];
        for batch in self.docs.chunks(100) {
            let shown = eval
                .run(json!({"op":"display","room":self.room,"ids":batch}))
                .await?;
            for (n, key) in batch.iter().enumerate() {
                if shown[n].is_object()
                    && shown[n]["hidden"].is_null()
                    && self.events[key].live(now)
                {
                    events.push(self.doc_event(key));
                }
            }
        }
        let managers = u64::from(automation_manager_bits(s["rules"].as_i64()));
        let mut parts = BTreeMap::new();
        for key in topo_order(&events) {
            let wire = &self.events[&key].wire;
            let c = &wire["c"];
            if wire["ev"]["t"] != "onb" || c["v"] != 1 {
                continue;
            }
            let Some(author) = wire["ev"]["a"].as_str() else {
                continue;
            };
            let member = &s["members"][author];
            if !ids(&s["owners"]).any(|owner| owner == author)
                && (member["m"] != "join" || member["perms"].as_u64().unwrap_or(0) & managers == 0)
            {
                continue;
            }
            let Ok(part) = serde_json::from_value::<Part>(c["part"].clone()) else {
                continue;
            };
            if part != Part::Welcome
                && let Ok(doc) = read_part(part, &c["body"])
            {
                parts.insert(part, (doc, c["ch"].as_str()));
            }
        }
        if parts.values().any(|(_, ch)| {
            !ch.and_then(|ch| view.channel(ch))
                .is_some_and(|c| c["history"] == true && c["sensitive"] == false)
        }) {
            return Ok(Some(frame));
        }
        let mut config = assemble(parts.iter().map(|(part, (doc, _))| (*part, doc)));
        if config.enabled {
            config.questions.retain(|q| q.when == When::Before);
            for option in config.questions.iter_mut().flat_map(|q| &mut q.options) {
                option.channels.clear();
                option.roles.clear();
            }
            frame["onboarding"] =
                json!({"room":self.room,"questions":config.questions,"rules":config.rules});
        }
        Ok(Some(frame))
    }
}
