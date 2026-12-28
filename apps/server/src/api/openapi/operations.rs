//! The same matched operation decides token scopes and available body formats.
use std::{collections::HashMap, sync::LazyLock};

use axum::http::Method;
use utoipa::openapi::RefOr;

pub struct Operation {
    pub id: String,
    pub json_body: bool,
    pub json_answer: bool,
}

/// Axum records the template it actually matched, including the nesting prefix.
/// Route parameter names need not be identical in the declaration and the router.
fn pattern(path: &str) -> String {
    path.strip_prefix("/api/v1")
        .unwrap_or(path)
        .split('/')
        .map(|piece| {
            if piece.starts_with('{') && piece.ends_with('}') {
                "{}"
            } else {
                piece
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

static OPERATIONS: LazyLock<HashMap<(Method, String), Operation>> = LazyLock::new(|| {
    let doc = crate::threads::run(
        "token-routes",
        64 * 1024 * 1024,
        crate::api::openapi::ApiDoc::full,
    )
    .expect("build API route index");
    let mut routes = HashMap::new();
    for (path, item) in doc.paths.paths {
        let path = pattern(&path);
        for (method, operation) in [
            (Method::GET, item.get),
            (Method::POST, item.post),
            (Method::PUT, item.put),
            (Method::DELETE, item.delete),
            (Method::PATCH, item.patch),
            (Method::HEAD, item.head),
            (Method::OPTIONS, item.options),
            (Method::TRACE, item.trace),
        ] {
            if let Some(op) = operation
                && let Some(id) = op.operation_id
            {
                let json_body = matches!(op.request_body, Some(RefOr::T(body)) if body.content.contains_key("application/json"));
                let json_answer = op.responses.responses.iter().any(|(code, response)| {
                    code.starts_with('2') && matches!(response, RefOr::T(r) if r.content.contains_key("application/json"))
                });
                let entry = Operation {
                    id,
                    json_body,
                    json_answer,
                };
                assert!(
                    routes.insert((method, path.clone()), entry).is_none(),
                    "duplicate route {path}"
                );
            }
        }
    }
    routes
});

pub fn lookup(method: &Method, template: &str) -> Option<&'static Operation> {
    let key = (method.clone(), pattern(template));
    OPERATIONS.get(&key).or_else(|| {
        (*method == Method::HEAD)
            .then(|| OPERATIONS.get(&(Method::GET, key.1)))
            .flatten()
    })
}
