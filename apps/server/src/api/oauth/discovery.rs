//! OIDC Discovery and RFC 8414 describe the same pinned provider. The instance
//! signing keys stay separate from the keys that sign OpenID tokens.
use super::client;
use crate::api::SettingsExt as _;
use crate::{
    api::{ApiError, ApiErrorBody},
    state::AppState,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, header},
};
use rchat_identity::{scopes, signin};
use serde_json::{Value, json};

type Document = ([(header::HeaderName, &'static str); 1], Json<Value>);

/// Discover the OpenID provider
///
/// The issuer and endpoints use the configured public URL. Supports authorization
/// codes with S256 PKCE and pairwise subjects. Publicly cacheable for five minutes.
#[utoipa::path(get,path="/.well-known/openid-configuration",tag="Applications",responses(
    (status=200,body=Object,description="OpenID Provider Metadata"),
    (status=404,body=ApiErrorBody,description="No provider is available here"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(()))]
pub(crate) async fn openid_configuration(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Document, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let settings = crate::api::Settings::cached(&state.db).await;
    let admin = settings.application_admin_scope;
    let encrypted = settings.e2ee && settings.application_encrypted_access;
    let metadata = settings.application_metadata_documents;
    let mut authentication = vec!["client_secret_basic", "client_secret_post", "none"];
    if metadata {
        authentication.push("private_key_jwt");
    }
    let supported: Vec<_> = scopes::all_scopes()
        .into_iter()
        .filter(|s| (!s.starts_with("encrypted.") || encrypted) && (*s != "admin" || admin))
        .collect();
    let mut doc = json!({
        "issuer":issuer,
        "authorization_endpoint":format!("{issuer}/oauth/authorize"),
        "pushed_authorization_request_endpoint":format!("{issuer}/oauth/par"),
        "token_endpoint":format!("{issuer}/oauth/token"),
        "introspection_endpoint":format!("{issuer}/oauth/introspect"),
        "revocation_endpoint":format!("{issuer}/oauth/revoke"),
        "introspection_endpoint_auth_methods_supported":authentication,
        "revocation_endpoint_auth_methods_supported":authentication,
        "device_authorization_endpoint":format!("{issuer}/oauth/device_authorization"),
        "userinfo_endpoint":format!("{issuer}/oauth/userinfo"),
        "jwks_uri":format!("{issuer}/oauth/jwks"),
        "scopes_supported":supported,
        "response_types_supported":["code"],
        "response_modes_supported":["query"],
        "grant_types_supported":["authorization_code","refresh_token",super::device::GRANT_TYPE],
        "subject_types_supported":["pairwise"],
        "id_token_signing_alg_values_supported":["RS256","ES256"],
        "token_endpoint_auth_methods_supported":authentication,
        "code_challenge_methods_supported":["S256"],
        "claims_supported":["sub","iss","aud","exp","iat","auth_time","nonce","acr","amr","azp","sid","at_hash","preferred_username","name","picture","updated_at","rchat_instance","groups","rchat_servers"],
        "acr_values_supported":signin::ACR_VALUES_SUPPORTED,
        "prompt_values_supported":["none","login","consent","select_account"],
        "display_values_supported":["page"],
        "claims_parameter_supported":false,
        "request_parameter_supported":false,
        "request_uri_parameter_supported":false,
        "require_pushed_authorization_requests":false,
        "authorization_response_iss_parameter_supported":true,
        "end_session_endpoint":format!("{issuer}/oauth/logout"),
        "backchannel_logout_supported":true,
        "backchannel_logout_session_supported":true,
        "frontchannel_logout_supported":false,
        "client_id_metadata_document_supported":metadata,
        "ui_locales_supported":["en"],
        "service_documentation":format!("{issuer}/api/docs"),
    });
    if settings.personal_tokens
        && settings.application_registration != crate::api::policy::ServerCreation::Nobody
    {
        doc["registration_endpoint"] = json!(format!("{issuer}/oauth/register"));
    }
    Ok(([(header::CACHE_CONTROL, "public, max-age=300")], Json(doc)))
}

/// Discover the OAuth authorization server
///
/// Returns the same metadata as the OpenID discovery document.
#[utoipa::path(get,path="/.well-known/oauth-authorization-server",tag="Applications",responses(
    (status=200,body=Object,description="OAuth authorization server metadata"),
    (status=404,body=ApiErrorBody,description="No provider is available here"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(()))]
pub(crate) async fn authorization_server(
    state: State<AppState>,
    headers: HeaderMap,
) -> Result<Document, ApiError> {
    openid_configuration(state, headers).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        instance::well_known_routes,
        oauth::authorize::tests::{SITE, json_response, pin, send},
        test_util::{each_db, site_sets},
    };
    use axum::http::StatusCode;

    #[tokio::test]
    async fn discovery_document_matches_controls() {
        for (state, temp) in each_db("provider_discovery").await {
            let openid = "/.well-known/openid-configuration";
            let oauth = "/.well-known/oauth-authorization-server";
            let unpinned = well_known_routes().with_state(state.clone());
            assert_eq!(
                send(&unpinned, openid, None, None).await.status(),
                StatusCode::NOT_FOUND
            );
            drop(unpinned);
            let state = pin(state);
            let http = well_known_routes().with_state(state.clone());
            let metadata = send(&http, openid, None, None).await;
            assert_eq!(metadata.status(), StatusCode::OK);
            assert_eq!(
                metadata.headers()[header::CACHE_CONTROL],
                "public, max-age=300"
            );
            let doc = json_response(metadata).await;
            assert_eq!(
                doc,
                json_response(send(&http, oauth, None, None).await).await
            );
            assert_eq!(doc["issuer"], SITE);
            assert_eq!(
                doc["registration_endpoint"],
                format!("{SITE}/oauth/register")
            );
            assert_eq!(doc["jwks_uri"], format!("{SITE}/oauth/jwks"));
            assert_eq!(
                doc["acr_values_supported"],
                json!(signin::ACR_VALUES_SUPPORTED)
            );
            assert_eq!(doc["code_challenge_methods_supported"], json!(["S256"]));
            assert!(
                !doc["claims_supported"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("email"))
            );
            let info = json_response(send(&http, "/.well-known/rchat", None, None).await).await;
            assert_eq!(
                info["oauth"],
                json!({"issuer":SITE,"metadata_url":format!("{SITE}{openid}")})
            );
            assert_ne!(info["jwks_uri"], doc["jwks_uri"]);
            site_sets(&state, json!({"personal_tokens":false})).await;
            let doc = json_response(send(&http, oauth, None, None).await).await;
            assert!(doc.get("registration_endpoint").is_none());
            site_sets(&state, json!({"oauth_provider":false})).await;
            for path in [openid, oauth] {
                let res = send(&http, path, None, None).await;
                assert_eq!(res.status(), StatusCode::NOT_FOUND);
                let body = json_response(res).await;
                assert_eq!(body["reason"]["kind"], "off_site");
                assert_eq!(body["reason"]["control"], "oauth_provider");
            }
            let info = json_response(send(&http, "/.well-known/rchat", None, None).await).await;
            assert!(info.get("oauth").is_none());
            drop(http);
            temp.done(state).await;
        }
    }
}
