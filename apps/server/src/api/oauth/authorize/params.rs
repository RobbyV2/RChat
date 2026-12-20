//! Only a validated return address can receive an OAuth response. The consent
//! page sees the host alone and never receives query parameters or a path.
use super::{Client, Fields, Problem};
use rchat_e2ee::device::application::ApplicationKeys;
use rchat_identity::{pkce, redirect::redirect_matches, scopes};
use serde::{Deserialize, Serialize};
use url::{Url, form_urlencoded};

#[derive(Serialize, Deserialize)]
pub(in crate::api::oauth) struct Authorization {
    pub client_id: String,
    pub rev: i64,
    pub issuer: String,
    pub redirect: String,
    pub challenge: String,
    pub state: Option<String>,
    pub nonce: Option<String>,
    pub scopes: Vec<String>,
    pub prompts: Vec<String>,
    pub login_hint: Option<String>,
    pub max_age: Option<i64>,
    pub wants_two_factor: bool,
    pub join_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_device: Option<ApplicationKeys>,
}

pub(super) fn verified_redirect(client: &Client, redirect: &str) -> bool {
    !redirect.is_empty() && redirect_matches(&client.settings.redirect_uris, redirect)
}

fn words(text: &str) -> Vec<String> {
    let mut output = Vec::new();
    for item in text.split(' ').filter(|s| !s.is_empty()) {
        if !output.iter().any(|s| s == item) {
            output.push(item.to_owned());
        }
    }
    output
}

pub(in crate::api::oauth) fn requested_scopes(
    client: &Client,
    text: &str,
) -> Result<Vec<String>, Problem> {
    let mut requested = words(text);
    let invalid = |msg| Problem::new("invalid_scope", msg);
    if requested.iter().any(|s| !scopes::scope_token_ok(s)) {
        return Err(invalid("Scope values must be plain ASCII"));
    }
    if !requested.iter().any(|s| s == "openid") {
        return Err(invalid("Ask for openid"));
    }
    requested.retain(|s| !matches!(s.as_str(), "phone" | "email" | "address"));
    requested.push("profile".to_owned());
    let requested = scopes::normalize_ticks(&requested);
    if requested.iter().any(|s| !client.allows(s)) {
        return Err(invalid(
            "This application may not ask for one of these scopes",
        ));
    }
    if client.settings.client_type != "confidential"
        && requested.iter().any(|s| s.starts_with("encrypted."))
    {
        return Err(invalid(
            "Encrypted permissions require a confidential application",
        ));
    }
    Ok(requested)
}

impl Authorization {
    pub(super) fn check(
        client: &Client,
        p: &Fields,
        issuer: String,
        pushed: bool,
        encrypted_allowed: bool,
    ) -> Result<Self, Problem> {
        if !verified_redirect(client, p.value("redirect_uri")) {
            return Err(Problem::invalid(
                "This application sent a return address it did not register",
            ));
        }
        if client.paused {
            return Err(Problem::new("access_denied", "This application is paused"));
        }
        if p.get("request").is_some() {
            return Err(Problem::new(
                "request_not_supported",
                "Request objects are not supported",
            ));
        }
        if client.settings.require_par && !pushed {
            return Err(Problem::invalid(
                "This application must push its request first",
            ));
        }
        if p.value("response_type") != "code" {
            return Err(Problem::new(
                "unsupported_response_type",
                "Only response_type=code is supported",
            ));
        }
        if p.get("response_mode").is_some_and(|s| s != "query") {
            return Err(Problem::invalid("Only response_mode=query is supported"));
        }
        if !client.grants("authorization_code") {
            return Err(Problem::new(
                "unauthorized_client",
                "This application can not use this flow",
            ));
        }
        let challenge = p.value("code_challenge");
        if !pkce::challenge_shape(challenge) || p.value("code_challenge_method") != "S256" {
            return Err(Problem::invalid("PKCE with S256 is required"));
        }
        let scopes = requested_scopes(client, p.value("scope"))?;
        let prompts = words(p.value("prompt"));
        if prompts.len() > 1 && prompts.iter().any(|s| s == "none") {
            return Err(Problem::invalid("prompt=none can not be combined"));
        }
        if prompts
            .iter()
            .any(|s| !matches!(s.as_str(), "none" | "consent" | "login" | "select_account"))
        {
            return Err(Problem::invalid("Unknown prompt value"));
        }
        let max_age = p
            .get("max_age")
            .map(|s| {
                if s.len() <= 9
                    && s.bytes().all(|c| c.is_ascii_digit())
                    && let Ok(n) = s.parse::<i64>()
                {
                    return Ok(n);
                }
                Err(Problem::invalid("max_age must be a number of seconds"))
            })
            .transpose()?;
        if scopes.iter().any(|s| s == "offline_access") && !client.grants("refresh_token") {
            return Err(Problem::new(
                "invalid_scope",
                "This application can not stay signed in",
            ));
        }
        let e2ee_device = if scopes.iter().any(|s| s.starts_with("encrypted.")) {
            if !pushed {
                return Err(Problem::invalid(
                    "Encrypted permissions require a pushed request",
                ));
            }
            if !encrypted_allowed {
                return Err(Problem::new(
                    "invalid_scope",
                    "Encrypted chat access is turned off on this site",
                ));
            }
            if !scopes.iter().any(|s| s == "encrypted.read") {
                return Err(Problem::new(
                    "invalid_scope",
                    "Encrypted permissions require encrypted.read",
                ));
            }
            let value = p
                .get("e2ee_device")
                .ok_or_else(|| Problem::invalid("Encrypted permissions require e2ee_device"))?;
            let invalid = Problem::invalid("e2ee_device must contain valid application keys");
            let keys: ApplicationKeys = serde_json::from_str(value).map_err(|_| invalid)?;
            keys.validate().map_err(|_| invalid)?;
            Some(keys)
        } else if p.get("e2ee_device").is_some() {
            return Err(Problem::invalid(
                "e2ee_device requires encrypted permissions",
            ));
        } else {
            None
        };
        let join_servers = words(p.value("join_servers"));
        if join_servers.len() > 5
            || join_servers.iter().any(|s| {
                s.len() > 64
                    || s.bytes()
                        .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, b'-' | b'_'))
            })
            || (!join_servers.is_empty() && !scopes.iter().any(|s| s == "servers.join"))
        {
            return Err(Problem::invalid(
                "Specify up to five servers with servers.join",
            ));
        }
        let checked = Self {
            client_id: client.id.clone(),
            rev: client.rev,
            issuer,
            redirect: p.value("redirect_uri").to_owned(),
            challenge: challenge.to_owned(),
            state: p.get("state").map(str::to_owned),
            nonce: p.get("nonce").map(str::to_owned),
            scopes,
            prompts,
            login_hint: p.get("login_hint").map(str::to_owned),
            max_age,
            wants_two_factor: p
                .value("acr_values")
                .split(' ')
                .any(|s| s == "urn:rchat:acr:2fa"),
            join_servers,
            e2ee_device,
        };
        let bytes = serde_json::to_vec(&checked).map_err(|_| Problem::server())?;
        if bytes.len() + 128 > crate::crypt::secrets::account::MAX_RECORD {
            return Err(Problem::invalid("The request is too long"));
        }
        Ok(checked)
    }
    pub fn live(&self, client: &Client, issuer: &str, encrypted_allowed: bool) -> bool {
        self.issuer == issuer
            && self.client_id == client.id
            && self.rev == client.rev
            && !client.paused
            && client.grants("authorization_code")
            && verified_redirect(client, &self.redirect)
            && self.scopes.iter().all(|s| client.allows(s))
            && (!self.scopes.iter().any(|s| s.starts_with("encrypted."))
                || (encrypted_allowed
                    && client.settings.client_type == "confidential"
                    && self.e2ee_device.is_some()))
    }
    pub fn host(&self) -> String {
        Url::parse(&self.redirect)
            .ok()
            .map(|url| url.host_str().unwrap_or_else(|| url.scheme()).to_owned())
            .unwrap_or_default()
    }
    pub fn prompt(&self, name: &str) -> bool {
        self.prompts.iter().any(|s| s == name)
    }
    pub fn back(&self, result: Result<&str, Problem>) -> String {
        redirect(&self.redirect, &self.issuer, self.state.as_deref(), result)
    }
}

pub(super) fn redirect(
    uri: &str,
    issuer: &str,
    state: Option<&str>,
    result: Result<&str, Problem>,
) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    match result {
        Ok(code) => {
            query.append_pair("code", code);
        }
        Err(problem) => {
            query
                .append_pair("error", problem.error)
                .append_pair("error_description", problem.error_description);
        }
    }
    if let Some(value) = state {
        query.append_pair("state", value);
    }
    query.append_pair("iss", issuer);
    let separator = if !uri.contains('?') {
        "?"
    } else if uri.ends_with(['?', '&']) {
        ""
    } else {
        "&"
    };
    format!("{uri}{separator}{}", query.finish())
}
