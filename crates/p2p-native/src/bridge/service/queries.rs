use super::*;
use rchat_p2p::{bridge::Post, proto::registers::frame_links_of};

impl Connection<'_> {
    pub(super) async fn control(&mut self, msg: Value) -> Result<(), Local> {
        let room = msg["room"].as_str().unwrap_or_default();
        let n = msg["n"].as_u64();
        match msg["op"].as_str().unwrap_or_default() {
            "config" => {
                self.on = msg["on"] == true;
                self.max = msg["servers_max"].as_u64().unwrap_or(0) as usize;
                self.redial = Instant::now();
                if !self.on {
                    let pending: Vec<_> = self.joins.keys().cloned().collect();
                    for room in pending {
                        self.leave(&room).await?
                    }
                    self.pipes.clear();
                    self.voice = super::voice::Voice::new(&self.node.limits);
                    self.dials.clear();
                    self.dialing.clear();
                }
                self.report_rooms();
            }
            "join" => {
                if let Some(n) = n {
                    let code = msg["code"]
                        .as_str()
                        .filter(|s| s.len() <= 8192)
                        .unwrap_or_default();
                    self.join(n, code).await?
                }
            }
            "leave" => self.leave(room).await?,
            "vleave" | "vhush" | "vrtc" if self.on => self.voice_control(room, &msg).await?,
            "framed" => {
                if let Some(r) = self.node.rooms.get_mut(room) {
                    r.frames = Some(frame_links_of(&msg["frames"]));
                }
            }
            "ask" => {
                if let Some(n) = n {
                    let data = if self.on && self.node.published.published(room) {
                        self.answer(room, &msg).await?
                    } else {
                        None
                    };
                    self.tell(match data {
                        Some(value) => json!({"op":"answer","n":n,"ok":true,"data":value}),
                        None => json!({"op":"answer","n":n,"ok":false}),
                    })
                }
            }
            _ => (),
        }
        Ok(())
    }

    async fn answer(&mut self, room: &str, ask: &Value) -> Result<Option<Value>, Local> {
        if ask["what"] == "voice" {
            return self.seat_guest(room, ask).await;
        }
        let r = self.node.rooms.get_mut(room).ok_or_else(invalid)?;
        let Some(view) = r.view.as_ref() else {
            return Ok(None);
        };
        let eval = &self.node.eval;
        let at = now();
        Ok(match ask["what"].as_str().unwrap_or_default() {
            "view" => view.public(),
            "page" => {
                if let Some(ch) = ask["ch"].as_str() {
                    r.page(eval, ch, None, ask["before"].as_str(), at).await?
                } else {
                    None
                }
            }
            "frame" => {
                if let Some(id) = ask["frame"].as_str() {
                    r.frame(eval, id, at).await?
                } else {
                    None
                }
            }
            "frame_page" => {
                if let Some(id) = ask["frame"].as_str()
                    && let Some(frame) = view.frame(id)
                    && let Some(ch) = frame["ch"].as_str()
                {
                    r.page(eval, ch, Some(id), None, at).await?
                } else {
                    None
                }
            }
            "frame_forum" => {
                if let (Some(id), Some(ch)) = (ask["frame"].as_str(), ask["ch"].as_str()) {
                    r.forum(
                        eval,
                        id,
                        ch,
                        ask["post"].as_str(),
                        ask["before"].as_str(),
                        at,
                    )
                    .await?
                } else {
                    None
                }
            }
            "post" => match self.node.posts.reserve(view, ask, at) {
                Post::Denied => None,
                Post::Refused(info) => Some(info),
                Post::Send(body) => {
                    let signed = r.sign(&self.node.member, eval, "msg", &body, at).await?;
                    let message = if let Some(id) = signed.last() {
                        r.message(eval, id, at).await?
                    } else {
                        None
                    };
                    let expected = format!("guest:{}", body["g"].as_str().unwrap_or_default());
                    if let Some(message) = message.filter(|m| m["author"]["id"] == expected) {
                        for id in signed {
                            self.push(room, &id).await?;
                            self.arrived(room, &id).await?;
                        }
                        Some(json!({"message":message}))
                    } else {
                        self.node.posts.release(ask);
                        None
                    }
                }
            },
            _ => None,
        })
    }

    pub(super) async fn arrived(&self, room: &str, id: &str) -> Result<(), Local> {
        let r = &self.node.rooms[room];
        let Some(view) = r.view.as_ref() else {
            return Ok(());
        };
        let Some(w) = r.wire(id) else { return Ok(()) };
        let Some(ch) = w["c"]["ch"].as_str() else {
            if w["ev"]["L"] == "c" {
                self.tell(json!({"op":"content","kind":"updated","room":room}))
            }
            return Ok(());
        };
        if view.channel(ch).is_some() {
            if let Some(message) = r.message(&self.node.eval, id, now()).await? {
                self.tell(
                    json!({"op":"content","room":room,"kind":"message","ch":ch,"message":message}),
                );
            } else {
                self.tell(json!({"op":"content","room":room,"kind":"changed","ch":ch}));
            }
        } else if view
            .frames()
            .iter()
            .any(|f| f["ch"] == ch && f["id"].as_str().and_then(|id| view.frame(id)).is_some())
        {
            self.tell(json!({"op":"content","room":room,"kind":"frame","ch":ch}));
        }
        Ok(())
    }
}
