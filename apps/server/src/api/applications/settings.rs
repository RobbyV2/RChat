//! Validate client metadata before storing it. Redirect matching uses the exact
//! registered bytes, including the path, query and letter case.
use rchat_identity::redirect::{ClientType, check_redirect};
use rchat_identity::scopes;
use serde::{Deserialize, Serialize};
use sqlx::{Row, any::AnyRow};
use utoipa::ToSchema;

use super::ApiError;

/// The application identity, sign-in flow and permissions it may request.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationSettings {
    /// Public application name with 2 to 32 visible characters.
    pub name: String,
    /// Public application description of up to 500 characters.
    pub description: Option<String>,
    /// Six-digit hex color for the generated icon, including the leading hash.
    pub icon_color: Option<String>,
    /// HTTPS address of the application home page.
    pub homepage_url: Option<String>,
    /// HTTPS address of the privacy policy.
    pub privacy_url: Option<String>,
    /// HTTPS address of the terms of use.
    pub terms_url: Option<String>,
    /// HTTPS endpoint where the application starts a sign-in.
    pub initiate_login_uri: Option<String>,
    /// Either `public` or `confidential`. Only confidential clients use secrets.
    #[serde(default = "confidential")]
    pub client_type: String,
    /// Up to ten exact callback addresses for sign-in.
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    /// Up to ten exact addresses to return to after sign-out.
    #[serde(default)]
    pub post_logout_uris: Vec<String>,
    /// HTTPS endpoint that accepts sign-out notifications.
    pub backchannel_uri: Option<String>,
    /// Whether a sign-out notification must identify the provider session.
    #[serde(default)]
    pub backchannel_session: bool,
    /// Allowed permissions. The site includes `openid` and `profile`.
    #[serde(default = "initial_scopes")]
    pub scopes: Vec<String>,
    /// Allowed permissions the person may leave out when granting access.
    #[serde(default)]
    pub optional_scopes: Vec<String>,
    /// Supported flows from `authorization_code`, `refresh_token` and `device_code`.
    #[serde(default = "initial_grants")]
    pub grant_types: Vec<String>,
    /// Whether the client must push authorization requests before redirecting.
    #[serde(default)]
    pub require_par: bool,
    /// ID token signature algorithm, `RS256` by default or `ES256`.
    #[serde(default = "rs256")]
    pub id_token_alg: String,
}

fn confidential() -> String {
    "confidential".into()
}
fn rs256() -> String {
    "RS256".into()
}
fn initial_scopes() -> Vec<String> {
    vec!["openid".into(), "profile".into()]
}
fn initial_grants() -> Vec<String> {
    vec!["authorization_code".into(), "refresh_token".into()]
}

pub(super) fn list(s: String) -> Result<Vec<String>, ApiError> {
    serde_json::from_str(&s).map_err(ApiError::internal)
}

impl ApplicationSettings {
    pub(crate) fn from_row(r: &AnyRow) -> Result<Self, ApiError> {
        Ok(Self {
            name: r.try_get("name")?,
            description: r.try_get("description")?,
            icon_color: r.try_get("icon_color")?,
            homepage_url: r.try_get("homepage_url")?,
            privacy_url: r.try_get("privacy_url")?,
            terms_url: r.try_get("terms_url")?,
            initiate_login_uri: r.try_get("initiate_login_uri")?,
            client_type: r.try_get("client_type")?,
            redirect_uris: list(r.try_get("redirect_uris")?)?,
            post_logout_uris: list(r.try_get("post_logout_uris")?)?,
            backchannel_uri: r.try_get("backchannel_uri")?,
            backchannel_session: r.try_get::<i64, _>("backchannel_session")? != 0,
            scopes: list(r.try_get("scopes")?)?,
            optional_scopes: list(r.try_get("optional_scopes")?)?,
            grant_types: list(r.try_get("grant_types")?)?,
            require_par: r.try_get::<i64, _>("require_par")? != 0,
            id_token_alg: r.try_get("id_token_alg")?,
        })
    }

    pub(crate) fn validate(&mut self) -> Result<(), ApiError> {
        self.validate_edit(false, false)
    }

    pub(super) fn validate_edit(
        &mut self,
        allow_admin: bool,
        allow_encrypted: bool,
    ) -> Result<(), ApiError> {
        let client = match self.client_type.as_str() {
            "public" => ClientType::Public,
            "confidential" => ClientType::Confidential,
            _ => {
                return Err(ApiError::invalid(
                    "Choose public or confidential",
                    "client_type",
                ));
            }
        };
        if self.description.as_ref().is_some_and(|text| {
            text.chars().count() > 500
                || text
                    .lines()
                    .any(|line| line.chars().any(crate::api::names::hidden_char))
        }) {
            return Err(ApiError::invalid(
                "Use up to 500 characters for the description",
                "description",
            ));
        }
        if self.icon_color.as_ref().is_some_and(|value| {
            !value.strip_prefix('#').is_some_and(|digits| {
                digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())
            })
        }) {
            return Err(ApiError::invalid(
                "Use a six-digit hex color such as #4287bf",
                "icon_color",
            ));
        }
        for (key, values) in [
            ("redirect_uris", &self.redirect_uris),
            ("post_logout_uris", &self.post_logout_uris),
        ] {
            if values.len() > 10 {
                return Err(ApiError::invalid("Register at most 10 addresses", key));
            }
            for uri in values {
                check_redirect(uri, client).map_err(|e| ApiError::invalid(e.text(), key))?;
            }
        }
        for (key, value) in [
            ("homepage_url", &self.homepage_url),
            ("privacy_url", &self.privacy_url),
            ("terms_url", &self.terms_url),
            ("initiate_login_uri", &self.initiate_login_uri),
            ("backchannel_uri", &self.backchannel_uri),
        ] {
            if let Some(uri) = value {
                if key == "backchannel_uri" && crate::api::oauth::backchannel::test_address(uri) {
                    continue;
                }
                check_redirect(uri, ClientType::Confidential).map_err(|_| {
                    ApiError::invalid(
                        "Enter an HTTPS address without credentials or a fragment",
                        key,
                    )
                })?;
            }
        }
        if !matches!(self.id_token_alg.as_str(), "RS256" | "ES256") {
            return Err(ApiError::invalid("Choose RS256 or ES256", "id_token_alg"));
        }
        if self.grant_types.is_empty()
            || self.grant_types.len() > 3
            || self.grant_types.iter().any(|s| {
                !matches!(
                    s.as_str(),
                    "authorization_code" | "refresh_token" | "device_code"
                )
            })
        {
            return Err(ApiError::invalid(
                "Choose a supported grant type",
                "grant_types",
            ));
        }
        if self.scopes.len() > scopes::SCOPES.len()
            || self.scopes.iter().any(|s| scopes::scope_def(s).is_none())
        {
            return Err(ApiError::invalid(
                "Choose permissions from the catalog",
                "scopes",
            ));
        }
        self.scopes.extend(initial_scopes());
        self.scopes = scopes::normalize_ticks(&self.scopes);
        if self.optional_scopes.len() > self.scopes.len()
            || self
                .optional_scopes
                .iter()
                .any(|s| !self.scopes.contains(s) || matches!(s.as_str(), "openid" | "profile"))
        {
            return Err(ApiError::invalid(
                "Only requested permissions can be optional",
                "optional_scopes",
            ));
        }
        if self.scopes.iter().any(|s| {
            (s == "admin" && !allow_admin)
                || (s.starts_with("encrypted.")
                    && (!allow_encrypted
                        || self.client_type != "confidential"
                        || !self.grant_types.iter().any(|g| g == "authorization_code")
                        || !self.scopes.iter().any(|s| s == "encrypted.read")))
        }) {
            return Err(ApiError::invalid(
                "This application cannot request that permission",
                "scopes",
            ));
        }
        if self.scopes.iter().any(|s| s == "admin") {
            self.optional_scopes.push("admin".to_owned());
        }
        for entries in [&mut self.optional_scopes, &mut self.grant_types] {
            entries.sort();
            entries.dedup();
        }
        Ok(())
    }
}
