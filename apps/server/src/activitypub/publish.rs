//! Public ActivityPub reads always use an anonymous viewer. Neither a session
//! nor a grant presented on a request can make a profile or its posts public.
use super::*;
use crate::api::lookup::{self, LookupClass};
use axum::http::{HeaderValue, header};

mod discovery;
mod publications;
#[cfg(test)]
mod tests;

pub(super) use publications::{activity, note};

const AS: &str = "https://www.w3.org/ns/activitystreams";
const ACTIVITY: &str = "application/activity+json";
const LINKED: &str = r#"application/ld+json; profile="https://www.w3.org/ns/activitystreams""#;
const JRD: &str = "application/jrd+json";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/webfinger", get(discovery::webfinger))
        .route("/ap/users/{username}", get(discovery::profile))
        .route("/ap/users/{username}/followers", get(discovery::followers))
        .route("/ap/users/{username}/following", get(discovery::following))
        .route("/ap/users/{username}/outbox", get(publications::outbox))
        .route(
            "/ap/users/{username}/activities/{id}",
            get(publications::by_id),
        )
        .route("/ap/posts/{id}", get(publications::by_post))
        .layer(axum::middleware::map_response(no_store))
}

async fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.append(header::VARY, HeaderValue::from_static("Accept"));
    response
}

/// Count each public request once, even when serving a page of activities.
/// Treat every unavailable account the same as an unknown name.
async fn read(
    state: &AppState,
    request: impl Future<Output = Result<Value, ApiError>>,
) -> Result<Value, ApiError> {
    let held = lookup::unmissed(state, None)?;
    lookup::take_for(state, LookupClass::Profile, None).await?;
    let result = match request.await {
        Err(e) if !e.failed() && e.status() != StatusCode::TOO_MANY_REQUESTS => Err(not_found()),
        other => other,
    };
    lookup::counted(held, result)
}

fn respond(headers: &HeaderMap, value: Value) -> Response {
    // The two ActivityStreams media types represent the same JSON document.
    let mut quality = [0.0_f32; 2];
    for accept in headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
    {
        for value in accept.split(',') {
            let mut params = value.split(';');
            let mime = params.next().unwrap_or_default().trim();
            let index = if mime.eq_ignore_ascii_case(ACTIVITY) {
                0
            } else if mime.eq_ignore_ascii_case("application/ld+json") {
                1
            } else {
                continue;
            };
            let weight = params
                .filter_map(|p| p.trim().split_once('='))
                .find(|(key, _)| key.eq_ignore_ascii_case("q"))
                .map_or(1.0, |(_, v)| v.parse::<f32>().unwrap_or_default());
            if (0.0..=1.0).contains(&weight) {
                quality[index] = quality[index].max(weight);
            }
        }
    }
    let mime = if quality[1] > quality[0] {
        LINKED
    } else {
        ACTIVITY
    };
    ([(header::CONTENT_TYPE, mime)], Json(value)).into_response()
}

fn web_profile(origin: &str, username: &str) -> String {
    format!("{origin}/users/{}/", segment(username))
}

/// The username in an actor URL can be reused. Bind every read to its
/// current immutable account number and repeat the check after slow work.
struct Author {
    username: String,
    uid: i64,
    follows: bool,
}

impl Author {
    async fn load(state: &AppState, username: &str) -> Result<Self, ApiError> {
        if !api::names::could_be_username(username)
            || username.trim() != username
            || matches!(username, "." | "..")
            || username.contains(['/', '\\'])
            || username.chars().any(api::names::hidden_char)
        {
            return Err(not_found());
        }
        let username = username.to_lowercase();
        let state = &state.clone().with_reader(state.db.clone());
        // actor_allowed resolves the anonymous profile through the same
        // relationship and visibility-cap gate used on the local site.
        let uid = account(state, &username).await?;
        if !policy::actor_allowed(state, &username).await? {
            return Err(not_found());
        }
        let controls = social_policy::author(state, &username).await?;
        if uid <= 0 || !controls.guest_posts || !controls.activitypub_publish {
            return Err(not_found());
        }
        Ok(Self {
            username,
            uid,
            follows: controls.post_follows,
        })
    }

    async fn refresh(&self, state: &AppState) -> Result<Self, ApiError> {
        let current = Self::load(state, &self.username).await?;
        if current.uid != self.uid {
            return Err(not_found());
        }
        Ok(current)
    }
}
