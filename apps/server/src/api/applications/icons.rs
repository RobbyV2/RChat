//! Uploaded icons use the same PNG and cache policy as brand images.
use super::proposals::{ApplicationOutcome, Command, submit};
use super::*;
use crate::api::brand;
use axum::body::Bytes;
use axum::extract::Query;
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[derive(Deserialize)]
pub struct Version {
    rev: Option<i64>,
}

pub(crate) fn check(bytes: &[u8]) -> Result<(), ApiError> {
    if bytes.len() > 256 * 1024 {
        return Err(ApiError::invalid_at(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Use a PNG no larger than 256 KiB",
            "icon",
        ));
    }
    if !brand::png_size(bytes).is_some_and(|(w, h)| w == h && (64..=512).contains(&w)) {
        return Err(ApiError::invalid(
            "Use a square PNG between 64 and 512 pixels wide",
            "icon",
        ));
    }
    Ok(())
}

/// Download an uploaded application icon
///
/// Request the revision shown on the public card to cache it. For a generated
/// identicon use the client id and icon color on that card.
#[utoipa::path(get,path="/api/v1/applications/{id}/icon",tag="Applications",params(("id"=String,Path,description="Client identifier"),("rev"=Option<i64>,Query,description="Identity revision")),responses(
    (status=200,body=Vec<u8>,content_type="image/png",description="Application icon"),
    (status=404,body=ApiErrorBody,description="No such uploaded icon")
),security(()))]
pub(crate) async fn application_icon(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<Version>,
) -> Result<Response, ApiError> {
    enabled(&state).await?;
    let (bytes, rev): (Vec<u8>, i64) = sqlx::query_as(
        "SELECT i.data,a.identity_rev FROM application_icons i JOIN applications a ON a.id=i.app_id
        WHERE a.id=$1 AND a.icon_kind='png' AND a.deleted_at IS NULL AND a.kind='oauth'",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let tag = brand::etag_of(&bytes);
    Ok(brand::image_response(
        bytes,
        &tag,
        (query.rev == Some(rev)).then_some(tag.as_str()),
    ))
}

pub(super) async fn store(
    conn: &mut AnyConnection,
    id: &str,
    bytes: Option<Vec<u8>>,
    now: i64,
) -> Result<(), ApiError> {
    let kind = if let Some(data) = bytes {
        check(&data)?;
        sqlx::query("INSERT INTO application_icons(app_id,data,updated_at) VALUES($1,$2,$3)
                ON CONFLICT(app_id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at")
            .bind(id).bind(data).bind(now).execute(&mut *conn).await?;
        "png"
    } else {
        sqlx::query("DELETE FROM application_icons WHERE app_id=$1")
            .bind(id)
            .execute(&mut *conn)
            .await?;
        "identicon"
    };
    sqlx::query("UPDATE applications SET icon_kind=$1 WHERE id=$2")
        .bind(kind)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Set an application icon
///
/// Upload a square PNG from 64 to 512 pixels wide, no larger than 256 KiB.
#[utoipa::path(put,path="/api/v1/applications/{id}/icon",tag="Applications",request_body(content=Vec<u8>,content_type="image/png"),params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationOutcome,description="Icon changed or proposed"),
    (status=400,body=ApiErrorBody,description="Expected a square PNG, 64 to 512 pixels"),
    (status=404,body=ApiErrorBody,description="No such application for this account"),
    (status=409,body=ApiErrorBody,description="Too many open proposals"),
    (status=413,body=ApiErrorBody,description="Image exceeds 256 KiB")
),security(("bearer"=[])))]
pub(crate) async fn set_application_icon(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    bytes: Bytes,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    check(&bytes)?;
    submit(
        &state,
        &session,
        &id,
        Command::Icon {
            png: Some(STANDARD.encode(bytes)),
        },
    )
    .await
}

/// Restore an application's generated identicon
///
/// Remove the uploaded PNG and use the generated icon based on the client id and icon color.
#[utoipa::path(delete,path="/api/v1/applications/{id}/icon",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationOutcome,description="Identicon restored or proposed"),
    (status=404,body=ApiErrorBody,description="No such application for this account"),
    (status=409,body=ApiErrorBody,description="Too many open proposals")
),security(("bearer"=[])))]
pub(crate) async fn reset_application_icon(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    submit(&state, &session, &id, Command::Icon { png: None }).await
}

#[cfg(test)]
mod tests {
    use super::check;
    fn image(w: u32, h: u32, size: usize) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        data.extend(w.to_be_bytes());
        data.extend(h.to_be_bytes());
        data.resize(size, 0);
        data
    }
    #[test]
    fn icon_png_checks() {
        for size in [64, 128, 512] {
            assert!(check(&image(size, size, 256 * 1024)).is_ok());
        }
        for bad in [
            image(63, 63, 48),
            image(513, 513, 48),
            image(128, 127, 48),
            image(128, 128, 256 * 1024 + 1),
            vec![0; 80],
        ] {
            assert!(check(&bad).is_err());
        }
    }
}
