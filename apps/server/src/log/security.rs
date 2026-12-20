//! Optional security events. Only the matched route is recorded, never the request URI.
use std::{cell::Cell, fmt, net::IpAddr};

use axum::{
    Router,
    extract::{MatchedPath, Request},
    http::{Method, StatusCode},
    middleware::Next,
    response::Response,
};
use serde::Serialize;
use tracing::{Event, Subscriber};
use tracing_subscriber::{
    fmt::{FmtContext, FormatEvent, FormatFields, format, format::Writer},
    registry::LookupSpan,
};

use crate::{
    api::{
        error::SecondFactorAsked,
        trust::classes::{Class, classify},
    },
    clock::Clock,
    server::client_ip::ClientIp,
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    SigninFailed,
    RateLimited,
    PowFailed,
    PowWait,
    PowRefused,
}

#[derive(Clone, Copy)]
struct Cause {
    event: Kind,
    cut: bool,
}

tokio::task_local! {
    static CAUSE: Cell<Option<Cause>>;
}

pub(crate) fn puzzle(event: Kind) {
    let _ = CAUSE.try_with(|c| c.set(Some(Cause { event, cut: false })));
}

pub(crate) fn denied(cut: bool) {
    let _ = CAUSE.try_with(|c| {
        c.set(Some(Cause {
            event: Kind::PowRefused,
            cut,
        }))
    });
}

fn cause(method: &Method, path: &str, response: &Response) -> Option<Cause> {
    if let Some(cause) = CAUSE.with(Cell::get) {
        return Some(cause);
    }
    let event = match response.status() {
        StatusCode::TOO_MANY_REQUESTS if response.headers().contains_key("x-trust-required") => {
            Kind::PowRefused
        }
        StatusCode::TOO_MANY_REQUESTS => Kind::RateLimited,
        StatusCode::UNAUTHORIZED
            if response.extensions().get::<SecondFactorAsked>().is_none()
                && matches!(
                    classify(method, path.strip_prefix("/api/v1")?),
                    Class::Signin | Class::Register
                ) =>
        {
            Kind::SigninFailed
        }
        _ => return None,
    };
    Some(Cause { event, cut: false })
}

#[derive(Serialize)]
struct Line<'a> {
    ts: i64,
    event: Kind,
    client: IpAddr,
    path: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    cut: bool,
}

pub(crate) fn observe(router: Router, key: ClientIp, clock: Clock) -> Router {
    router.layer(axum::middleware::from_fn(
        move |req: Request, next: Next| {
            let clock = clock.clone();
            let client = key.exact(req.extensions(), req.headers());
            let path = req.extensions().get::<MatchedPath>().cloned();
            let method = req.method().clone();
            CAUSE.scope(Cell::new(None), async move {
                let response = next.run(req).await;
                let path = path.as_ref().map_or("/{*page}", MatchedPath::as_str);
                if let Some(client) = client
                    && let Some(Cause { event, cut }) = cause(&method, path, &response)
                    && let Ok(line) = serde_json::to_string(&Line {
                        ts: clock.unix(),
                        event,
                        client,
                        path,
                        cut,
                    })
                {
                    tracing::info!(target: "rchat::security", "{line}");
                }
                response
            })
        },
    ))
}

/// Preserve the normal server log format and leave the machine-readable lines as plain JSON.
pub struct Format;

impl<S, N> FormatEvent<S, N> for Format
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        if event.metadata().target() == "rchat::security" {
            ctx.field_format().format_fields(writer.by_ref(), event)?;
            writeln!(writer)
        } else {
            format().format_event(ctx, writer, event)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, response::IntoResponse, routing::post};
    use std::{
        io,
        net::SocketAddr,
        sync::{Arc, Mutex},
    };
    use tower_service::Service;
    use tracing::instrument::WithSubscriber;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn event_lines_have_only_the_address_and_route_template() {
        use crate::config::AppConfig;
        assert!(!AppConfig::defaults().security_log);
        assert!(
            AppConfig::from_map(&[("SECURITY_LOG", "on")])
                .unwrap()
                .security_log
        );
        let buf = Buffer::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .event_format(Format)
            .with_writer(move || writer.clone())
            .finish();
        let router = Router::new()
            .route(
                "/api/v1/auth/login",
                post(|| async { StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/api/v1/auth/second_factor",
                post(|| async {
                    let mut res = StatusCode::UNAUTHORIZED.into_response();
                    res.extensions_mut().insert(SecondFactorAsked);
                    res
                }),
            )
            .route(
                "/api/v1/users/{username}",
                post(|| async { StatusCode::TOO_MANY_REQUESTS }),
            )
            .route(
                "/wait",
                post(|| async {
                    puzzle(Kind::PowWait);
                    StatusCode::TOO_MANY_REQUESTS
                }),
            )
            .route(
                "/failed",
                post(|| async {
                    puzzle(Kind::PowFailed);
                    StatusCode::BAD_REQUEST
                }),
            )
            .route(
                "/denied",
                post(|| async {
                    denied(true);
                    StatusCode::NOT_FOUND
                }),
            )
            .route(
                "/token",
                post(|| async { crate::api::ApiError::trust_required("general", None) }),
            );
        let mut app = observe(router, ClientIp(Default::default()), Clock::fixed(123));
        async {
            for path in [
                "/api/v1/auth/login",
                "/api/v1/auth/second_factor",
                "/api/v1/users/kai",
                "/wait",
                "/failed",
                "/denied",
                "/token",
            ] {
                let request = Request::post(format!("{path}?token=private"))
                    .extension(SocketAddr::from(([192, 0, 2, 1], 5432)))
                    .header("authorization", "Bearer private")
                    .header("x-forwarded-for", "192.0.2.5")
                    .body(Body::from("private"))
                    .unwrap();
                app.call(request).await.unwrap();
            }
        }
        .with_subscriber(subscriber)
        .await;
        let raw = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let expected = [
            ("signin_failed", "/api/v1/auth/login"),
            ("rate_limited", "/api/v1/users/{username}"),
            ("pow_wait", "/wait"),
            ("pow_failed", "/failed"),
            ("pow_refused", "/denied"),
            ("pow_refused", "/token"),
        ];
        assert_eq!(lines.len(), expected.len(), "{raw}");
        for (line, (event, path)) in lines.iter().zip(expected) {
            let mut want =
                serde_json::json!({"ts":123, "event":event, "client":"192.0.2.1", "path":path});
            if path == "/denied" {
                want["cut"] = true.into();
            }
            assert_eq!(line, &want);
        }
    }
}
