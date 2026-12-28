//! Only compare data that describes the post itself. Counters and viewer
//! permissions naturally differ between the author and the anonymous reader.
use super::{Check, bounded, peertube};
use rchat_client::{Client, api};
use reqwest::{StatusCode, header};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const PRIVATE: &str = "Choose your own public post that guests can read, without a reply, warning or sensitive content.";
const CONTENT: &str = "Could not confirm the current public version of this post.";
const VIDEO: &str = "Choose an available public MP4 or WebM video up to 64 MiB.";
const MAX_VIDEO: usize = 64 * 1024 * 1024;

pub(super) struct Source<'a> {
    author: &'a str,
    id: i64,
    client: &'a Client,
    guest: Client,
    origin: Url,
}

#[derive(PartialEq)]
pub(super) struct Post {
    link: Url,
    body: String,
    created: i64,
    edited: Option<i64>,
    image: Option<String>,
    media: Option<Attachment>,
}

#[derive(PartialEq)]
struct Attachment {
    kind: String,
    mime: String,
    size: i64,
    revision: String,
    expires: i64,
}

pub(super) struct Video<'a> {
    pub title: String,
    pub mime: &'a str,
    pub size: usize,
    revision: &'a str,
}

impl Post {
    fn checked(post: api::ProfilePost, author: &str, id: i64, mut origin: Url) -> Check<Self> {
        if post.author.username != author
            || post.id != id
            || !matches!(post.audience, api::ProfilePostAudience::Public)
            || post.sensitive == Some(true)
            || post.content_warning.flatten().is_some()
            || post.parent_unavailable == Some(true)
            || post.reply_to.flatten().is_some()
            || post.thread_root.flatten().is_some_and(|root| root != id)
            || post.body.chars().count() > 500
        {
            return Err(PRIVATE);
        }
        origin
            .path_segments_mut()
            .map_err(|_| CONTENT)?
            .clear()
            .extend(["users", author, "posts", &id.to_string(), ""]);
        Ok(Self {
            link: origin,
            body: post.body,
            created: post.created_at,
            edited: post.edited_at.flatten(),
            image: post.image.flatten().map(|image| image.revision),
            media: post.media.flatten().map(|media| Attachment {
                kind: media.kind,
                mime: media.mime,
                size: media.size,
                revision: media.revision,
                expires: media.expires_at,
            }),
        })
    }

    pub(super) fn message(&self) -> String {
        if self.body.trim().is_empty() {
            self.link.to_string()
        } else {
            format!("{}\n\n{}", self.body, self.link)
        }
    }

    pub(super) fn video(&self, channel: u64, description: &str) -> Check<Video<'_>> {
        let media = self.media.as_ref().ok_or(VIDEO)?;
        let size = usize::try_from(media.size).map_err(|_| VIDEO)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| VIDEO)?
            .as_secs();
        if media.kind != "video"
            || !(1..=MAX_VIDEO).contains(&size)
            || media.expires <= now as i64
            || media.revision.len() != 32
            || !media.revision.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(VIDEO);
        }
        let mut title: String = self
            .body
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(120)
            .collect();
        if title.trim().chars().count() < 3 {
            title = "RChat video".into();
        }
        peertube::validate(channel, &title, description, &media.mime)?;
        Ok(Video {
            title,
            mime: &media.mime,
            size,
            revision: &media.revision,
        })
    }
}

impl<'a> Source<'a> {
    pub(super) fn new(client: &'a Client, author: &'a str, id: i64) -> Check<Self> {
        let origin = Url::parse(client.origin()).map_err(|_| CONTENT)?;
        if origin.scheme() != "https"
            || origin.host_str().is_none_or(|host| {
                let host = host.trim_end_matches('.');
                host.ends_with(".onion") || host.ends_with(".i2p")
            })
            || matches!(author, "" | "." | "..")
            || author.contains(['/', '\\'])
            || id < 1
        {
            return Err("Publishing requires a hosted profile on a direct HTTPS origin.");
        }
        // No local storage, session token or ambient account credentials.
        let guest = Client::builder(client.origin())
            .build()
            .map_err(|_| CONTENT)?;
        Ok(Self {
            author,
            id,
            client,
            guest,
            origin,
        })
    }

    async fn read(&self, reader: &Client) -> Check<Post> {
        let post = reader
            .api()
            .profile_posts_get_post(self.author, self.id, &Default::default())
            .send()
            .await
            .map_err(|_| PRIVATE)?
            .value;
        Post::checked(post, self.author, self.id, self.origin.clone())
    }

    pub(super) async fn review(&self) -> Check<Post> {
        let own = self.read(self.client).await?;
        let public = self.read(&self.guest).await?;
        if own != public {
            return Err(CONTENT);
        }
        Ok(public)
    }

    pub(super) async fn download(
        &self,
        http: &reqwest::Client,
        video: &Video<'_>,
    ) -> Check<Vec<u8>> {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| CONTENT)?
            .clear()
            .extend([
                "api",
                "v1",
                "users",
                self.author,
                "posts",
                &self.id.to_string(),
                "media",
            ]);
        url.query_pairs_mut()
            .append_pair("revision", video.revision);
        let response = http
            .get(url.clone())
            .header(header::CACHE_CONTROL, "no-cache, no-store")
            .send()
            .await
            .map_err(|_| VIDEO)?;
        if response.status() != StatusCode::OK
            || response.url() != &url
            || response.headers().contains_key(header::CONTENT_RANGE)
            || response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                != Some(video.mime)
        {
            return Err(VIDEO);
        }
        let data = bounded(response, video.size).await?;
        if data.len() != video.size {
            return Err(VIDEO);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn checked(overrides: Value) -> Check<Post> {
        let mut post = json!({
            "author": { "username": "lee", "display_name": "Lee", "avatar_kind": "identicon" },
            "audience": "public",
            "body": "An update from the garden",
            "created_at": 150,
            "id": 29
        });
        post.as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        Post::checked(
            serde_json::from_value(post).unwrap(),
            "lee",
            29,
            Url::parse("https://chat.example:8443/").unwrap(),
        )
    }

    #[test]
    fn public_originals_include_only_the_text_and_canonical_url() {
        let post = checked(json!({"tags": ["extra"], "edited_at": null})).unwrap();
        assert_eq!(
            post.message(),
            "An update from the garden\n\nhttps://chat.example:8443/users/lee/posts/29/"
        );
        let link = checked(json!({"body": ""})).unwrap();
        assert_eq!(
            link.message(),
            "https://chat.example:8443/users/lee/posts/29/"
        );
        assert!(checked(json!({"mentions": ["sam"]})).unwrap() == post);
        for change in [
            json!({"edited_at": 155}),
            json!({"created_at": 160}),
            json!({"body": "Revised"}),
        ] {
            assert!(checked(change).unwrap() != post);
        }
    }

    #[test]
    fn context_or_visibility_changes_prevent_copying() {
        for change in [
            json!({"audience": "profile"}),
            json!({"audience": "private"}),
            json!({"id": 30}),
            json!({"author": {"username":"sam","display_name":"Lee","avatar_kind":"identicon"}}),
            json!({"sensitive": true}),
            json!({"content_warning": "spoiler"}),
            json!({"reply_to": 2}),
            json!({"parent_unavailable": true}),
            json!({"thread_root": 14}),
            json!({"body": "a".repeat(501)}),
        ] {
            assert!(checked(change).is_err());
        }
    }

    #[test]
    fn video_requires_matching_revision_size_format_and_lifetime() {
        let revision = "0123456789abcdef0123456789abcdef";
        let mut media = json!({
            "kind":"video","mime":"video/webm","height":360,"width":640,
            "size": MAX_VIDEO,"duration_ms": 1000, "expires_at": i64::MAX,"revision": revision
        });
        let post = checked(json!({"media": media, "body": "ab"})).unwrap();
        let video = post.video(1, &post.message()).unwrap();
        assert_eq!(video.title, "RChat video");
        assert_eq!(video.size, MAX_VIDEO);
        assert!(post.video(0, &post.message()).is_err());
        media["revision"] = json!("a".repeat(32));
        assert!(checked(json!({"media": media,"body":"ab"})).unwrap() != post);
        for (field, value) in [
            ("kind", json!("audio")),
            ("mime", json!("video/ogg")),
            ("expires_at", json!(1)),
            ("size", json!(-1)),
            ("size", json!(MAX_VIDEO + 1)),
            ("revision", json!("")),
        ] {
            let mut invalid = media.clone();
            invalid[field] = value;
            let post = checked(json!({"media": invalid})).unwrap();
            assert!(post.video(1, &post.message()).is_err());
        }
    }
}
