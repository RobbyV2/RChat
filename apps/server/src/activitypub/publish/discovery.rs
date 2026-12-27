//! WebFinger only resolves this instance's accounts. Never construct an
//! advertised link or a key id from Host or a forwarded request header.
use super::*;
use percent_encoding::percent_decode_str;

const PROFILE_PAGE: &str = "http://webfinger.net/rel/profile-page";

struct Resource {
    value: String,
    relations: Vec<String>,
}

impl Resource {
    fn parse(uri: &Uri) -> Result<Self, ApiError> {
        let mut resource = None;
        let mut relations = Vec::new();
        for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        {
            match key.as_ref() {
                "resource" if resource.is_none() && !value.is_empty() => {
                    resource = Some(value.into_owned())
                }
                "resource" => return Err(invalid()),
                "rel" => relations.push(value.into_owned()),
                _ => {}
            }
        }
        Ok(Self {
            value: resource.ok_or_else(invalid)?,
            relations,
        })
    }

    fn username(&self, base: &str, authority: &str) -> Result<String, ApiError> {
        if let Some(account) = self.value.strip_prefix("acct:") {
            let (name, host) = account.split_once('@').ok_or_else(not_found)?;
            if !host.eq_ignore_ascii_case(authority) || name.contains(['?', '#']) {
                return Err(not_found());
            }
            return Ok(name.to_owned());
        }
        // An actor's canonical URI can also be the query resource. Reject
        // other authorities, path aliases, fragments and encoded separators.
        let segment = self
            .value
            .strip_prefix(&format!("{base}/ap/users/"))
            .ok_or_else(not_found)?;
        let name = percent_decode_str(segment)
            .decode_utf8()
            .map_err(|_| not_found())?;
        if actor(base, &name) != self.value {
            return Err(not_found());
        }
        Ok(name.into_owned())
    }

    fn wants(&self, relation: &str) -> bool {
        self.relations.is_empty() || self.relations.iter().any(|r| r == relation)
    }
}

async fn describe(state: &AppState, query: &Resource) -> Result<Value, ApiError> {
    let base = origin(state)?;
    let host = base.strip_prefix("https://").ok_or_else(not_found)?;
    let name = query.username(&base, host)?;
    let author = Author::load(state, &name).await?;
    let username = &author.username;
    let id = actor(&base, username);
    let web = web_profile(&base, username);
    let mut links = Vec::new();
    if query.wants("self") {
        links.push(json!({"rel":"self","type":ACTIVITY,"href":id}));
    }
    if query.wants(PROFILE_PAGE) {
        links.push(json!({"rel":PROFILE_PAGE,"type":"text/html","href":web}));
    }
    Ok(json!({
        "subject":format!("acct:{username}@{host}"),"aliases":[id,web],"links":links,
    }))
}

pub(super) async fn webfinger(State(state): State<AppState>, uri: Uri) -> Response {
    let result = async {
        if !policy::enabled(&state).await? {
            return Err(not_found());
        }
        let query = Resource::parse(&uri)?;
        let data = read(&state, describe(&state, &query)).await?;
        Ok::<_, ApiError>(([(header::CONTENT_TYPE, JRD)], Json(data)))
    }
    .await;
    let mut response = result.into_response();
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

async fn person(state: &AppState, name: &str) -> Result<Value, ApiError> {
    let base = origin(state)?;
    let author = Author::load(state, name).await?;
    let pem = signatures::public_key(state, &author.username).await?;
    // Key generation can take time. Never attach its result to a different
    // holder of this name, or expose a profile after consent was withdrawn.
    let author = author.refresh(state).await?;
    let display: String = sqlx::query_scalar(
        "SELECT display_name FROM users WHERE uid=$1 AND username=$2
         AND suspended_at IS NULL AND password_hash<>'!purging'",
    )
    .bind(author.uid)
    .bind(&author.username)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let id = actor(&base, &author.username);
    let mut profile = json!({
        "@context":[AS,"https://w3id.org/security/v1"],
        "type":"Person","id":id,"preferredUsername":author.username,"name":display,
        "url":web_profile(&base,&author.username),
        "inbox":format!("{id}/inbox"),"outbox":format!("{id}/outbox"),
        "publicKey":{"id":format!("{id}#main-key"),"owner":id,"publicKeyPem":pem}
    });
    if author.follows {
        profile["followers"] = json!(format!("{id}/followers"));
        profile["following"] = json!(format!("{id}/following"));
    }
    Ok(profile)
}

pub(super) async fn profile(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    Ok(respond(
        &headers,
        read(&state, person(&state, &name)).await?,
    ))
}

// Public totals never contain identities, follow ids, or unaccepted requests.
async fn total(state: &AppState, name: &str, incoming: bool) -> Result<Value, ApiError> {
    let base = origin(state)?;
    let author = Author::load(state, name).await?;
    if !author.follows {
        return Err(not_found());
    }
    let (direction, path) = if incoming {
        ("in", "followers")
    } else {
        ("out", "following")
    };
    let count:i64=sqlx::query_scalar(
        "SELECT COUNT(*) FROM ap_follows f WHERE f.local_uid=$1 AND f.direction=$2 AND f.state='accepted'
         AND NOT EXISTS(SELECT 1 FROM ap_moderation m WHERE m.local_uid=f.local_uid
             AND m.remote=f.remote AND m.kind='block')")
        .bind(author.uid).bind(direction).fetch_one(&state.db).await?;
    if !author.refresh(state).await?.follows {
        return Err(not_found());
    }
    let id = actor(&base, &author.username);
    Ok(
        json!({"@context":AS,"type":"OrderedCollection","id":format!("{id}/{path}"),"totalItems":count}),
    )
}

pub(super) async fn followers(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    Ok(respond(
        &headers,
        read(&state, total(&state, &name, true)).await?,
    ))
}

pub(super) async fn following(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    Ok(respond(
        &headers,
        read(&state, total(&state, &name, false)).await?,
    ))
}
