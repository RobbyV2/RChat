//! A grant's API traffic shares the person's ordinary limits. Only a
//! validated access token with permission for this operation can spend its
//! application's allowance. A second token for the same pair shares it.
use crate::{
    api::{ApiError, lookup},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use axum::http::StatusCode;
use std::{sync::LazyLock, time::Duration};

static PAIRS: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-api-user", 200_000));
static TOTAL: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-api", 100_000));

pub(super) async fn take(state: &AppState, application: &str, uid: i64) -> Result<(), ApiError> {
    let pair = Policy::Tokens {
        burst: f64::from(state.limits.rate_limit_burst),
        per_sec: state.limits.rate_limit_per_second as f64,
    };
    PAIRS
        .take(state, &format!("{application}:{uid}"), pair, 1.)
        .await
        .map_err(|wait| {
            lookup::limited(
                "oauth_api",
                "This application is making too many requests for you",
                wait,
            )
        })?;
    let ceiling = Policy::Window {
        limit: rchat_identity::limits::APPLICATION_PER_MINUTE,
        window: Duration::from_secs(60),
    };
    TOTAL
        .take(state, application, ceiling, 1.)
        .await
        .map_err(|wait| {
            ApiError::capacity(
                StatusCode::TOO_MANY_REQUESTS,
                "This application is at capacity",
                crate::api::error::Cap::ApplicationApi,
                Some(wait.as_secs_f64().ceil().max(1.) as u64),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::{
            oauth::{authorize::tests::pin, principal, token::tests::signed_in},
            test_util::each_db,
            trust::testing::{Who, general, get, serve, turn_on},
        },
        limits::Limits,
    };
    use rchat_identity::codes::SecretKind;
    use std::sync::Arc;

    #[tokio::test]
    async fn tokens_pay_pow_bound_to_the_token() {
        for (state, temp) in each_db("app_token_proof").await {
            let state = pin(state);
            let (http, owner, _, _, tokens) = signed_in(&state).await;
            let access = tokens["access_token"].as_str().unwrap();
            turn_on(&state).await;
            let served = serve(&state).await;
            let reader = Who::account("203.0.113.51", access);
            assert_eq!(get(&served, &reader, "/friends").await.status, 429);
            let proof = general(&served, &reader).await;
            let paid = reader.with(&proof);
            let answer = get(&served, &paid, "/friends").await;
            assert_eq!(answer.status, 200, "{}", answer.body);
            let session = Who::account(reader.from, &owner);
            assert_eq!(
                get(&served, &session.with(&proof), "/friends").await.status,
                429
            );
            let other = general(&served, &session).await;
            assert_eq!(
                get(&served, &reader.with(&other), "/friends").await.status,
                429
            );
            drop(served);
            drop(http);
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn rates_per_app_and_person() {
        for (state, temp) in each_db("app_rates").await {
            let state = state.with_limits(Arc::new(Limits {
                rate_limit_burst: 1,
                rate_limit_per_second: 1,
                ..Default::default()
            }));
            take(&state, "one", 1).await.unwrap();
            let blocked = take(&state, "one", 1).await.unwrap_err();
            assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
            take(&state, "two", 1).await.unwrap();
            take(&state, "one", 2).await.unwrap();
            TOTAL
                .take(
                    &state,
                    "full",
                    Policy::Window {
                        limit: rchat_identity::limits::APPLICATION_PER_MINUTE,
                        window: Duration::from_secs(60),
                    },
                    f64::from(rchat_identity::limits::APPLICATION_PER_MINUTE),
                )
                .await
                .unwrap();
            assert_eq!(
                take(&state, "full", 3).await.unwrap_err().status(),
                StatusCode::TOO_MANY_REQUESTS
            );
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn lookup_budget_per_app_and_person() {
        for (state, temp) in each_db("app_lookups").await {
            let state = pin(state).with_limits(Arc::new(Limits {
                lookup_profile_per_minute: 10,
                lookup_misses_per_hour: 4,
                ..Default::default()
            }));
            let (http, _, _, _, tokens) = signed_in(&state).await;
            let mut user = principal::resolve(
                &state,
                tokens["access_token"].as_str().unwrap(),
                SecretKind::Access,
            )
            .await
            .unwrap()
            .unwrap()
            .user;
            let class = lookup::LookupClass::Profile;
            for _ in 0..2 {
                lookup::take(&state, class, Some(&user)).unwrap();
                lookup::unmissed(&state, Some(&user)).unwrap().spend();
            }
            assert!(lookup::take(&state, class, Some(&user)).is_err());
            assert!(lookup::unmissed(&state, Some(&user)).is_err());
            user.principal = principal::Principal::Session;
            for _ in 0..2 {
                lookup::take(&state, class, Some(&user)).unwrap();
                lookup::unmissed(&state, Some(&user)).unwrap().spend();
            }
            assert!(lookup::unmissed(&state, Some(&user)).is_err());
            drop(http);
            temp.done(state).await;
        }
    }
}
