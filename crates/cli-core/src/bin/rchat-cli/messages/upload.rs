//! The API takes one attachment per message. Check the entire selection before
//! opening a DM or uploading anything, then stream from those same handles.
use super::{
    Client, Conversation, Encryption, Exit, Place, Result, Send, api, display, encryption,
    requests, submitted,
};
use rchat_cli_core::{files::Name, output::Fields};
use rchat_client::{
    multipart::{Form, Part},
    wire::Message,
};
use serde_json::json;
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;
use zeroize::Zeroizing;

pub(super) struct Prepared {
    text: Zeroizing<String>,
    files: Vec<Upload>,
}

struct Upload {
    file: File,
    name: Name,
    bytes: u64,
    limit: u64,
}

impl Prepared {
    pub(super) async fn new(
        client: &Client,
        args: &Send,
        data_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let text = if args.edit {
            super::editor::compose(&crate::directory(data_dir)?).await?
        } else {
            submitted(args.text.clone().unwrap_or_default(), !args.file.is_empty())?
        };
        if args.file.is_empty() {
            return Ok(Self {
                text,
                files: vec![],
            });
        }
        let info = client
            .api()
            .instance()
            .send()
            .await
            .map_err(requests::failure)?
            .value;
        if !info.features.uploads {
            if info.features.p2p_attachments {
                eprintln!("Server uploads are off. Use RChat to share a file peer to peer.");
            } else {
                eprintln!("File uploads are disabled on this instance.");
            }
            return Err(Exit::Disabled);
        }
        let limit = u64::try_from(info.limits.upload_bytes).map_err(|_| Exit::Refused)?;
        if limit == 0 || text.chars().count() as i64 > info.limits.message_chars {
            eprintln!("The message exceeds the instance's limits.");
            return Err(Exit::Limit);
        }
        let files = args
            .file
            .iter()
            .map(|path| Upload::open(path, limit))
            .collect::<Result<_>>()
            .inspect_err(|exit| match exit {
                Exit::Limit => {
                    eprintln!("A file exceeds the instance's {limit}-byte upload limit.")
                }
                _ => eprintln!("Choose readable regular files for --file. Links are refused."),
            })?;
        Ok(Self { text, files })
    }

    pub(super) async fn send(
        self,
        conversation: &mut Conversation,
        reply: Option<i64>,
    ) -> Result<()> {
        if self.files.is_empty() {
            return receipt(&conversation.send(&self.text, reply).await?);
        }
        let parent = conversation.parent().await?;
        let mode = encryption(&conversation.client, Some(parent)).await?;
        if mode == Encryption::Encrypted
            && self.files.iter().any(|f| {
                !rchat_crypto::file::Layout::new(f.bytes).is_ok_and(|l| l.sealed_size() <= f.limit)
            })
        {
            eprintln!("An encrypted attachment exceeds the instance's upload limit.");
            return Err(Exit::Limit);
        }
        for (sent, file) in self.files.into_iter().enumerate() {
            let (text, reply) = if sent == 0 {
                (self.text.as_str(), reply)
            } else {
                ("", None)
            };
            match file.send(conversation, parent, mode, text, reply).await {
                Ok(message) => receipt(&message)?,
                Err(error) if sent > 0 => {
                    eprintln!(
                        "{sent} file message(s) sent before the failure. Check the conversation before retrying."
                    );
                    return Err(if error == Exit::UnknownOutcome {
                        error
                    } else {
                        Exit::Partial
                    });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn receipt(message: &Message) -> Result<()> {
    display(
        &json!({"id":message.id, "channel_id":message.channel_id, "dm_id":message.dm_id, "encrypted":message.e2ee.is_some()}),
    )
}

impl Upload {
    fn open(path: &Path, limit: u64) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(Exit::Usage)?;
        if !Fields::default().allow_argument("filename", &json!(name).to_string()) {
            return Err(Exit::Usage);
        }
        let (file, bytes) = rchat_cli_core::files::open_regular(path, limit)?;
        Ok(Self {
            file,
            name: Name::received(name),
            bytes,
            limit,
        })
    }

    async fn send(
        self,
        conversation: &mut Conversation,
        parent: Place,
        mode: Encryption,
        text: &str,
        reply: Option<i64>,
    ) -> Result<Message> {
        let client = &conversation.client;
        // Pin the mode across a batch. A check only at message send would
        // already have disclosed a clear upload if the setting changed.
        if mode != encryption(client, Some(parent)).await? || mode == Encryption::Unknown {
            eprintln!("The conversation's encryption status changed or is unavailable.");
            return Err(Exit::Refused);
        }
        if mode == Encryption::Encrypted {
            let Place::Dm(id) = conversation.place else {
                eprintln!("Encrypted attachments need a direct conversation.");
                return Err(Exit::Refused);
            };
            if parent != Place::Dm(id) || reply.is_some() || client.data_dir().is_none() {
                eprintln!("Use an approved local device and omit --reply-to for an encrypted DM.");
                return Err(Exit::Refused);
            }
            return conversation
                .device()
                .await?
                .send_dm_file(id, text, self.name.as_str(), self.file, self.bytes)
                .await
                .map_err(|error| match error {
                    rchat_client::Error::Attachment => {
                        eprintln!(
                            "The encrypted attachment or direct conversation is unavailable."
                        );
                        Exit::Refused
                    }
                    rchat_client::Error::Decode => Exit::UnknownOutcome,
                    error => requests::failure(error),
                });
        }
        let place = match parent {
            Place::Channel(id) => format!("c:{id}"),
            Place::Dm(id) => format!("d:{id}"),
            Place::Thread(_) => return Err(Exit::Refused),
        };
        if self.file.metadata().map_err(|_| Exit::Error)?.len() != self.bytes {
            return Err(Exit::Conflict);
        }
        let stream = tokio::fs::File::from_std(self.file).take(self.bytes);
        let body = reqwest::Body::wrap_stream(ReaderStream::new(stream));
        let part =
            Part::stream_with_length(body, self.bytes).file_name(self.name.as_str().to_owned());
        let media = client
            .api()
            .upload_media(
                &api::UploadMediaParams {
                    place: Some(place),
                    ..Default::default()
                },
                Form::new().part("file", part),
            )
            .send()
            .await
            .map_err(requests::failure)?
            .value;
        if !super::live_upload(&media, client.server_time_ms() / 1000)
            || media.size.is_some_and(|size| size as u64 > self.limit)
        {
            return Err(Exit::UnknownOutcome);
        }
        // Check the conversation again after the transfer, before posting any text.
        conversation
            .send_with_media(text, reply, Some((&media, parent)))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::test_support::{client, media, message};
    use axum::{
        Json, Router,
        body::Bytes,
        extract::Query,
        http::HeaderMap,
        routing::{get, post},
    };
    use serde_json::Value;
    use std::{
        collections::HashMap,
        fs,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[cfg(unix)]
    #[test]
    fn a_checked_upload_is_a_pinned_regular_file_with_a_bounded_size() {
        use rustix::fs::{CWD, Mode, mkfifoat};
        use std::{io::Read, os::unix::fs::symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain");
        let link = dir.path().join("link");
        let pipe = dir.path().join("pipe");
        fs::write(&path, b"ok").unwrap();
        symlink(&path, &link).unwrap();
        mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
        for bad in [dir.path(), &link, &pipe, Path::new("/dev/null")] {
            assert_eq!(Upload::open(bad, 10).err(), Some(Exit::Usage));
        }
        assert_eq!(Upload::open(&path, 1).err(), Some(Exit::Limit));
        let mut upload = Upload::open(&path, 2).unwrap();
        fs::rename(&path, dir.path().join("original")).unwrap();
        fs::write(&path, b"no").unwrap();
        let mut data = Vec::new();
        upload.file.read_to_end(&mut data).unwrap();
        assert_eq!(data, b"ok");
    }

    // Discovery is also read by rchat-client for its shared message-rate limiter.
    fn discovery() -> Value {
        json!({
            "api_url":"","api_version":"v1","api_versions":["v1"],"host":"test","id":"test",
            "instance_url":"","jwks_uri":"","name":"Test","public_url":"","sfu":false,
            "software":"rchat","version":"test","widgets":true,"ws_url":"","e2ee":true,
            "auth":{"password_login":true,"providers":[],"registration":"open"},
            "ice":{"relay":false,"stun":[],"turn":false},
            "features":{"backup_phrase":true,"guests":true,"identity_assertions":true,
                "lookups":true,"p2p_attachments":false,"p2p_backup":false,"previews":true,
                "report_forms":true,"reports":true,"uploads":true,"web_push":false},
            "limits":{"assertion_ttl_secs":1,"avatar_upload_bytes":1,"catch_up_delay_ms":1,
                "media_retention_secs":1,"message_chars":100,"name_chars":10,"p2p":{},
                "p2p_backup_bytes":0,"p2p_backup_total_bytes":0,"page_size":100,
                "reconnect_base_ms":1,"reconnect_cap_ms":2,"reconnect_floor_ms":1,
                "resync_jitter_ms":1,"scheduled_per_account":0,"servers_per_account":0,
                "session_idle_secs":0,"session_max_age_secs":0,"upload_bytes":2,
                "upload_kept_limited":false},
        })
    }

    fn site() -> Router {
        Router::new()
            .route("/api/v1/instance", get(|| async { Json(discovery()) }))
            .route(
                "/api/v1/pow/status",
                get(|| async {
                    Json(json!({"enabled":false,"needs":{"general":false,"signin":false}}))
                }),
            )
    }

    #[tokio::test]
    async fn a_file_receipt_must_match_the_live_stored_attachment() {
        let app = site()
            .route(
                "/api/v1/settings",
                get(|| async { Json(json!({"e2ee":false})) }),
            )
            .route(
                "/api/v1/channels/7/messages",
                post(|| async { Json(message(8)) }),
            );
        let mut chat = Conversation {
            client: client(app).await,
            place: Place::Channel(7),
            device: None,
        };
        let stored = media(8, 3);
        assert_eq!(
            chat.send_with_media("", None, Some((&stored, Place::Channel(8))))
                .await
                .err(),
            Some(Exit::Refused)
        );
        assert_eq!(
            chat.send_with_media("", None, Some((&stored, Place::Channel(7))))
                .await
                .err(),
            Some(Exit::UnknownOutcome)
        );
    }

    #[tokio::test]
    async fn multipart_streams_one_checked_file_per_message_and_quotes_only_once() {
        let uploads = Arc::new(AtomicUsize::new(0));
        let posts = Arc::new(AtomicUsize::new(0));
        let uploaded = uploads.clone();
        let posted = posts.clone();
        let app = site()
            .route(
                "/api/v1/settings",
                get(|| async { Json(json!({"e2ee":false})) }),
            )
            .route(
                "/api/v1/media",
                post(
                    move |Query(q): Query<HashMap<String, String>>,
                          headers: HeaderMap,
                          body: Bytes| async move {
                        assert_eq!(q["place"], "c:7");
                        assert_eq!(headers["authorization"], "Bearer test-session");
                        assert!(
                            headers["content-type"]
                                .to_str()
                                .unwrap()
                                .starts_with("multipart/form-data;")
                        );
                        let n = uploaded.fetch_add(1, Ordering::SeqCst);
                        let part = std::str::from_utf8(&body).unwrap();
                        assert!(part.contains(&format!("name=\"file\"; filename=\"{n}.txt\"")));
                        assert!(part.contains(&format!("\r\n\r\nf{n}\r\n")));
                        Json(media(n as i64 + 1, 2))
                    },
                ),
            )
            .route(
                "/api/v1/channels/7/messages",
                post(move |Json(body): Json<Value>| async move {
                    let n = posted.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["content"], if n == 0 { "caption" } else { "" });
                    assert_eq!(
                        body["reply_to"],
                        if n == 0 { json!(42) } else { Value::Null }
                    );
                    assert_eq!(body["media_id"], format!("{:032x}", n + 1));
                    Json(message(n as i64 + 1))
                }),
            );
        let mut chat = Conversation {
            client: client(app).await,
            place: Place::Channel(7),
            device: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let file = vec![dir.path().join("0.txt"), dir.path().join("1.txt")];
        fs::write(&file[0], "f0").unwrap();
        fs::write(&file[1], "big").unwrap();
        let args = Send {
            place: "7".into(),
            text: Some("caption".into()),
            edit: false,
            file,
            reply_to: Some(42),
        };
        assert_eq!(
            Prepared::new(&chat.client, &args, None).await.err(),
            Some(Exit::Limit)
        );
        assert_eq!(uploads.load(Ordering::SeqCst), 0);
        fs::write(&args.file[1], "f1").unwrap();
        Prepared::new(&chat.client, &args, None)
            .await
            .unwrap()
            .send(&mut chat, args.reply_to)
            .await
            .unwrap();
        assert_eq!(uploads.load(Ordering::SeqCst), 2);
        assert_eq!(posts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_encrypted_batch_refuses_padding_overflow_and_a_switch_to_clear() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        fs::write(&file, "ok").unwrap();
        for (limit, expected) in [(2, Exit::Limit), (100_000, Exit::Refused)] {
            let reads = Arc::new(AtomicUsize::new(0));
            let app = site().route(
                "/api/v1/settings",
                get(move || async move {
                    Json(json!({"e2ee":reads.fetch_add(1, Ordering::SeqCst) == 0}))
                }),
            );
            let mut chat = Conversation {
                client: client(app).await,
                place: Place::Dm(7),
                device: None,
            };
            let batch = Prepared {
                text: Zeroizing::new("caption".into()),
                files: vec![Upload::open(&file, limit).unwrap()],
            };
            assert_eq!(batch.send(&mut chat, None).await, Err(expected));
            assert!(chat.device.is_none());
        }
    }

    #[tokio::test]
    async fn a_private_dm_never_uploads_or_sends_a_caption_even_if_the_switch_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, "ok").unwrap();
        for first in [json!({"e2ee":true}), json!({}), json!({"e2ee":false})] {
            let reads = Arc::new(AtomicUsize::new(0));
            let desired = usize::from(first["e2ee"].as_bool() == Some(false));
            let uploads = Arc::new(AtomicUsize::new(0));
            let uploaded = uploads.clone();
            let app = site()
                .route(
                    "/api/v1/settings",
                    get(move || async move {
                        let value = if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                            first
                        } else {
                            json!({"e2ee":true})
                        };
                        Json(value)
                    }),
                )
                .route(
                    "/api/v1/media",
                    post(move || async move {
                        uploaded.fetch_add(1, Ordering::SeqCst);
                        Json(media(1, 2))
                    }),
                );
            let mut chat = Conversation {
                client: client(app).await,
                place: Place::Dm(7),
                device: None,
            };
            let result = Upload::open(&path, 2)
                .unwrap()
                .send(
                    &mut chat,
                    Place::Dm(7),
                    if desired == 1 {
                        Encryption::Clear
                    } else {
                        Encryption::Encrypted
                    },
                    "caption",
                    None,
                )
                .await;
            assert_eq!(result.err(), Some(Exit::Refused));
            assert_eq!(uploads.load(Ordering::SeqCst), desired);
            assert!(chat.device.is_none());
        }
    }
}
