pub(super) mod operations;

use std::sync::LazyLock;

use axum::Json;
use axum::Router;
use axum::routing::get;
use utoipa::openapi::path::{ParameterBuilder, ParameterIn};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{ContentBuilder, ObjectBuilder, Ref, RefOr, Required, ResponseBuilder, Type};
use utoipa::{Modify, OpenApi};
use utoipa_swagger_ui::SwaggerUi;

use super::oauth::scope_map::Permissions;
use crate::state::AppState;

struct Bearer;

// Give the serde discriminator synthesized by utoipa a description in each tagged variant.
struct Discriminators;
impl utoipa::Modify for Discriminators {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::Schema;
        let Some(components) = doc.components.as_mut() else {
            return;
        };
        for (name, about) in [
            ("ApplicationEdit", "Setting or action to change."),
            ("AppWrite", "Create, update or delete this record."),
            ("ModerateApplication", "Moderation decision to apply."),
            ("RemovedSetting", "Kind of setting the owner can restore."),
            ("ExchangeResp", "Identifies the exchange result."),
            ("PlaceAddress", "Kind of hosted destination in the URL."),
            ("PreviewBlock", "Section to show on the server card."),
            ("LinkRoom", "Kind of room that contains the message."),
            ("LocatedRoom", "Kind of destination the reader may open."),
        ] {
            let Some(RefOr::T(Schema::OneOf(variants))) = components.schemas.get_mut(name) else {
                continue;
            };
            for variant in &mut variants.items {
                if let RefOr::T(Schema::Object(object)) = variant
                    && let Some(RefOr::T(Schema::Object(kind))) =
                        object.properties.get_mut(match name {
                            "ApplicationEdit" => "change",
                            "AppWrite" => "op",
                            "ModerateApplication" => "action",
                            _ => "kind",
                        })
                {
                    kind.description = Some(about.into());
                }
            }
        }
    }
}

/// Documents `X-Audit-Reason` on every operation that changes something (the header is read on
/// those only): the reason is kept with each audit log entry the request writes.
struct AuditReason;

const AUDIT_REASON: &str = "Why, for the server's audit log: percent-encoded UTF-8, at most 300 characters once decoded and trimmed, no control characters. Kept with every audit log entry the request writes";
const AUDIT_REASON_BAD: &str = "an `X-Audit-Reason` header that is not percent-encoded text (`The audit reason must be percent-encoded text`) or is longer than 300 characters (`The audit reason is too long`)";

impl Modify for AuditReason {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        for (path, item) in doc.paths.paths.iter_mut() {
            if !path.starts_with("/api/v1/") {
                continue;
            }
            let operations = [
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.patch,
            ];
            for operation in operations.into_iter().flatten() {
                let header = ParameterBuilder::new()
                    .name("X-Audit-Reason")
                    .parameter_in(ParameterIn::Header)
                    .required(Required::False)
                    .description(Some(AUDIT_REASON))
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String).build()))
                    .build();
                operation
                    .parameters
                    .get_or_insert_with(Vec::new)
                    .push(RefOr::T(header));
                match operation.responses.responses.get_mut("400") {
                    Some(RefOr::T(listed)) => {
                        listed.description =
                            format!("{}; or {AUDIT_REASON_BAD}", listed.description);
                        listed
                            .content
                            .entry("application/json".to_string())
                            .or_insert_with(|| {
                                RefOr::T(
                                    ContentBuilder::new()
                                        .schema(Some(Ref::from_schema_name("ApiErrorBody")))
                                        .build(),
                                )
                            });
                    }
                    Some(RefOr::Ref(_)) => {}
                    None => {
                        let bad = ResponseBuilder::new()
                            .description(format!("Malformed request: {AUDIT_REASON_BAD}"))
                            .content(
                                "application/json",
                                ContentBuilder::new()
                                    .schema(Some(Ref::from_schema_name("ApiErrorBody")))
                                    .build(),
                            )
                            .build();
                        operation
                            .responses
                            .responses
                            .insert("400".to_string(), RefOr::T(bad));
                    }
                }
            }
        }
    }
}

/// Adds the 503 a busy database gives to every operation that reads or writes it.
struct Busy;

/// Paths that never wait for the database, or answer for it themselves.
const NEVER_BUSY: [&str; 6] = [
    "/_rchat/metrics",
    "/api/v1/health",
    "/api/v1/ready",
    "/scim/v2/ServiceProviderConfig",
    "/scim/v2/ResourceTypes",
    "/scim/v2/Schemas",
];

const BUSY: &str = "`Server busy, try again in a moment`: the database did not answer in time. Retry after the seconds in the `Retry-After` header";

impl Modify for Busy {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        for (path, item) in doc.paths.paths.iter_mut() {
            if NEVER_BUSY.contains(&path.as_str()) {
                continue;
            }
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.patch,
            ];
            for operation in operations.into_iter().flatten() {
                match operation.responses.responses.get_mut("503") {
                    Some(RefOr::T(listed)) => {
                        listed.description = format!("{}. Also {BUSY}", listed.description);
                    }
                    Some(RefOr::Ref(_)) => {}
                    None => {
                        let content = if path.starts_with("/scim/") {
                            ("application/scim+json", ContentBuilder::new().build())
                        } else {
                            (
                                "application/json",
                                ContentBuilder::new()
                                    .schema(Some(Ref::from_schema_name("ApiErrorBody")))
                                    .build(),
                            )
                        };
                        let busy = ResponseBuilder::new()
                            .description(BUSY)
                            .content(content.0, content.1)
                            .build();
                        operation
                            .responses
                            .responses
                            .insert("503".to_string(), RefOr::T(busy));
                    }
                }
            }
        }
    }
}

impl Modify for Bearer {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        doc.components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "metrics",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .description(Some("Configured metrics scraper token"))
                        .build(),
                ),
            );
        doc.components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "scim",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .description(Some("Configured SCIM provisioning token"))
                        .build(),
                ),
            );
        doc.components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "bearer",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .description(Some(
                            "A session token from `POST /api/v1/auth/register`, `POST /api/v1/auth/login`, `POST /api/v1/auth/recovery` or `POST /api/v1/auth/oidc/exchange`, sent as `Authorization: Bearer <token>`. Sessions can expire after an idle period or a maximum lifetime set by the instance or account policy. `POST /api/v1/auth/logout` revokes one session, a password change revokes all others, and recovery revokes every earlier session. An unknown token on an endpoint that also allows guests is treated as no token.",
                        ))
                        .build(),
                ),
            );
    }
}

#[derive(OpenApi)]
#[openapi(
    paths(
        crate::infrastructure::domains::verify::domain_challenge,
        crate::infrastructure::domains::handoff::handoff_pair,
        crate::infrastructure::domains::handoff::handoff_mint,
        crate::infrastructure::domains::handoff::handoff_exchange,
        crate::infrastructure::mesh::gateway::mesh_settings,
        crate::infrastructure::mesh::gateway::set_mesh_settings,
        crate::infrastructure::waku::waku_nodes,
        crate::infrastructure::waku::waku_mesh,
        crate::infrastructure::stores::tiers::warm::stage_filecoin_piece,
        crate::infrastructure::stores::public::pin_ipfs_media,
        crate::infrastructure::stores::public::open_ipfs_media,
        crate::infrastructure::stores::public::unpin_ipfs_media,
        crate::infrastructure::stores::destinations::pin_device_media,
        crate::infrastructure::stores::destinations::open_device_media,
        crate::infrastructure::stores::destinations::remove_device_media,
        crate::infrastructure::cards::address_card,
        crate::infrastructure::cards::resolve,
        crate::infrastructure::mesh::mesh_devices,
        crate::infrastructure::mesh::pair_mesh_device,
        crate::infrastructure::mesh::unpair_mesh_device,
        crate::infrastructure::mesh::mesh_pairings,
        crate::infrastructure::mesh::mesh_uplink,
        crate::infrastructure::mesh::server_mesh,
        crate::infrastructure::mesh::set_server_mesh,
        crate::infrastructure::stores::handlers::storage_offer,
        crate::infrastructure::stores::handlers::media_where,
        crate::infrastructure::stores::handlers::server_storage,
        crate::infrastructure::stores::handlers::put_server_storage,
        crate::fed::api::fed_status,
        crate::fed::lookup::fed_invite,
        crate::fed::lookup::fed_icon,
        crate::fed::lookup::fed_profile,
        crate::fed::lookup::fed_avatar,
        crate::fed::lookup::fed_directory,
        crate::activitypub::client::activitypub_discover,
        crate::activitypub::client::activitypub_accounts,
        crate::activitypub::client::activitypub_feed,
        crate::activitypub::client::activitypub_follow,
        crate::activitypub::client::activitypub_reaction,
        crate::activitypub::client::activitypub_reply,
        crate::activitypub::client::activitypub_interactions,
        crate::activitypub::client::activitypub_remove_reply,
        crate::activitypub::client::activitypub_moderate,
        crate::activitypub::client::activitypub_report,
        crate::fed::rooms::list_partners,
        crate::fed::rooms::add_partner,
        crate::fed::rooms::remove_partner,
        crate::fed::reports::report_receipt,
        crate::fed::servers::files::remote_upload,
        crate::fed::servers::files::remote_media,
        crate::fed::servers::member::remote_servers,
        crate::fed::servers::member::remote_instance,
        crate::fed::servers::member::remote_join,
        crate::fed::servers::member::remote_leave,
        crate::fed::servers::member::remote_server,
        crate::fed::servers::member::remote_members,
        crate::fed::servers::member::remote_messages,
        crate::fed::servers::member::remote_send,
        crate::fed::servers::member::remote_thread,
        crate::fed::servers::member::remote_reply,
        crate::fed::servers::member::remote_react,
        crate::fed::servers::member::remote_unreact,
        crate::fed::servers::member::remote_pins,
        crate::fed::servers::activity::remote_read,
        crate::fed::servers::search::remote_search,
        crate::fed::servers::member::remote_pin,
        crate::fed::servers::member::remote_unpin,
        crate::fed::servers::member::remote_poll,
        crate::fed::servers::member::remote_vote,
        crate::fed::servers::member::remote_retract_vote,
        crate::fed::servers::member::remote_add_option,
        crate::fed::servers::member::remote_close_poll,
        crate::fed::servers::member::remote_reopen_poll,
        crate::fed::servers::member::remote_voters,
        crate::fed::servers::member::remote_edit,
        crate::fed::servers::member::remote_delete,
        crate::fed::servers::management::server_federation,
        crate::fed::servers::management::update_server_federation,
        crate::fed::servers::management::server_federation_hosts,
        crate::fed::servers::management::put_server_federation_host,
        crate::fed::servers::management::delete_server_federation_host,
        super::scim::config,
        super::scim::types,
        super::scim::schemas,
        super::scim::list,
        super::scim::one,
        super::scim::create,
        super::scim::put,
        super::scim::patch,
        super::scim::delete,
        super::scim::group_one,
        super::scim::group_list,
        super::scim::group_create,
        super::scim::group_put,
        super::scim::group_edit,
        super::scim::group_delete,
        super::auth::register,
        super::registration::check_registration_code,
        super::auth::login,
        super::oidc::start,
        super::oidc::ticket,
        super::oidc::list,
        super::oidc::unlink,
        super::oidc::unlink_ticket_provider,
        super::oidc::callback,
        super::oidc::exchange,
        super::forward_auth::forward_exchange,
        super::oidc::exchange_confirmation,
        super::oidc::backchannel_logout,
        super::oidc::client_consent,
        super::auth::words,
        super::recovery::challenge,
        super::recovery::recover,
        super::auth::me,
        super::access_profiles::account_policy,
        super::access_profiles::account_policy_servers,
        super::auth::patch_me,
        super::auth::change_password,
        super::recovery::status,
        super::recovery::set_phrase,
        super::two_factor::status,
        super::applications::list_applications,
        super::applications::register_application,
        super::oauth::cimd::preview_metadata,
        super::oauth::cimd::adopt_metadata,
        super::applications::get_application,
        super::applications::changes::edit_application,
        super::applications::changes::delete_application,
        super::applications::members::application_members,
        super::applications::members::invite_application_member,
        super::applications::members::remove_application_member,
        super::applications::members::application_invitations,
        super::applications::members::answer_application_invitation,
        super::applications::proposals::votes::application_proposals,
        super::applications::proposals::votes::vote_application,
        super::applications::servers::request_seat,
        super::applications::servers::request_endorsement,
        super::applications::servers::withdraw_endorsement,
        super::applications::servers::accept_seat,
        super::applications::servers::remove_seat,
        super::applications::servers::accept_endorsement,
        super::applications::servers::withdraw_server_endorsement,
        super::applications::servers::application_servers,
        super::applications::servers::server_applications,
        super::applications::proposals::votes::seat_proposals,
        super::applications::proposals::votes::vote_seat,
        super::applications::restores::application_removals,
        super::applications::restores::restore_application,
        super::applications::application_card,
        super::applications::application_audit,
        super::applications::moderation::request_application_admin,
        super::applications::moderation::application_admin_request,
        super::applications::icons::application_icon,
        super::applications::icons::set_application_icon,
        super::applications::icons::reset_application_icon,
        super::applications::secrets::issue_application_secret,
        super::applications::secrets::revoke_application_secret,
        super::grants::connected_applications,
        super::grants::narrow_grant,
        super::grants::remove_connection,
        super::grants::sign_out_application,
        super::grants::activity::application_activity,
        super::tokens::list_tokens,
        super::tokens::create_token,
        super::tokens::patch_token,
        super::tokens::rotate_token,
        super::tokens::revoke_token,
        super::tokens::revoke_tokens,
        super::two_factor::sign_in::finish,
        super::two_factor::requirements::status,
        super::two_factor::devices::list,
        super::two_factor::devices::forget_every,
        super::two_factor::devices::forget_one,
        super::two_factor::begin,
        super::two_factor::confirm,
        super::two_factor::off,
        super::two_factor::recovery_codes,
        super::recovery::remove_phrase,
        super::account_deletion::request,
        super::account_deletion::cancel,
        super::p2p_backup::list_backups,
        super::p2p_backup::get_backup,
        super::p2p_backup::list_versions,
        super::p2p_backup::get_version,
        super::p2p_backup::put_backup,
        super::p2p_backup::delete_version,
        super::p2p_backup::delete_backup,
        super::p2p_identity::list_identities,
        super::p2p_listings::put_listing,
        super::p2p_listings::delete_listing,
        super::p2p_listings::list_listings,
        super::p2p_listings::search_listings,
        super::webhooks::p2p::list_hooks,
        super::webhooks::p2p::create_hook,
        super::webhooks::p2p::reset_hook_token,
        super::webhooks::p2p::delete_hook,
        super::webhooks::p2p::execute_hook,
        super::webhooks::p2p::list_posts,
        super::webhooks::p2p::ack_posts,
        super::bridge::bridge_card,
        super::bridge::bridge_join,
        super::bridge::bridge_publication,
        super::bridge::pipe,
        super::device_move::create_slot,
        super::device_move::claim_slot,
        super::device_move::relay_socket,
        super::device_move::grants::create_grant,
        super::device_move::grants::revoke_grant,
        super::device_move::grants::redeem,
        super::webhooks::p2p_out::list_out_hooks,
        super::webhooks::p2p_out::create_out_hook,
        super::webhooks::p2p_out::update_out_hook,
        super::webhooks::p2p_out::reset_out_secret,
        super::webhooks::p2p_out::delete_out_hook,
        super::webhooks::p2p_out::list_out_deliveries,
        super::webhooks::p2p_out::test_out_hook,
        super::webhooks::p2p_out::push_out_events,
        super::apps::workspace_apps,
        super::apps::install_workspace,
        super::apps::workspace_app,
        super::apps::update_workspace,
        super::apps::remove_workspace,
        super::apps::dm::dm_apps,
        super::apps::dm::install_dm_app,
        super::apps::dm::clear_dm_apps,
        super::apps::open_workspace,
        super::apps::discussion::app_mark,
        super::apps::discussion::app_unmark,
        super::apps::discussion::app_marks,
        super::apps::discussion::app_replies,
        super::apps::discussion::app_reply,
        super::apps::discussion::app_edit_reply,
        super::apps::discussion::app_delete_reply,
        super::apps::grants::app_grants,
        super::apps::grants::app_grant,
        super::apps::grants::app_revoke,
        super::apps::actions::app_action,
        super::apps::migration::app_migration,
        super::apps::remote::app_remote_access,
        super::apps::remote::app_remote_manage,
        super::apps::remote::relay::remote_app_call,
        super::apps::links::app_link_remote,
        super::apps::records::storage::app_usage,
        super::apps::records::storage::app_shrink,
        super::apps::records::storage::app_retention,
        super::apps::grants::app_share_links,
        super::apps::grants::app_share_link,
        super::apps::grants::app_end_share_link,
        super::apps::grants::app_claim_share_link,
        super::apps::links::app_links,
        super::apps::links::app_link_offer,
        super::apps::links::app_link_decide,
        super::apps::transfer::app_export,
        super::apps::transfer::app_import,
        super::apps::app_query,
        super::apps::app_record,
        super::apps::app_write,
        super::apps::app_signals,
        super::apps::send_app_signal,
        super::apps::office::doc_state,
        super::apps::office::doc_edit,
        super::apps::office::doc_versions,
        super::apps::office::doc_save,
        super::apps::office::doc_version,
        super::apps::office::doc_restore,
        super::apps::office::sheet_values,
        super::apps::office::sheet_export,
        super::apps::office::sheet_import,
        super::rooms::events::upcoming_events,
        super::rooms::events::server_events,
        super::rooms::events::channel_events,
        super::rooms::events::create_event,
        super::rooms::events::edit_event,
        super::rooms::events::cancel_event,
        super::rooms::events::notify_me,
        super::rooms::events::stop_notifying,
        super::rooms::events::interested,
        super::rooms::events::start_event,
        super::rooms::controls::room_status,
        super::rooms::controls::mute_member,
        super::rooms::controls::unmute_member,
        super::rooms::controls::disconnect_member,
        super::rooms::controls::start_stage,
        super::rooms::controls::answer_invite,
        super::rooms::controls::offer_speaker,
        super::rooms::controls::lower_hands,
        super::rooms::events::end_event,
        super::rooms::room_view,
        super::rooms::room_messages,
        super::p2p_identity::get_identity,
        super::p2p_identity::put_identity,
        super::p2p_identity::delete_identity,
        super::e2ee::devices::get_me,
        super::e2ee::devices::application_state,
        super::e2ee::applications::get,
        super::e2ee::applications::register,
        super::e2ee::applications::update,
        super::e2ee::devices::put_identity,
        super::e2ee::backup::get_backup,
        super::e2ee::backup::put_backup,
        super::e2ee::backup::delete_backup,
        super::e2ee::backup::put_items,
        super::e2ee::backup::list_items,
        super::e2ee::devices::put_account,
        super::e2ee::devices::register_device,
        super::e2ee::devices::bind_challenge,
        super::e2ee::devices::bind,
        super::e2ee::devices::user_devices,
        super::e2ee::devices::upload_keypackages,
        super::e2ee::devices::approve,
        super::e2ee::devices::approval,
        super::e2ee::devices::revoke,
        super::e2ee::devices::rename,
        super::e2ee::devices::share,
        super::e2ee::groups::get_group,
        super::e2ee::groups::put_group,
        super::e2ee::groups::commit,
        super::e2ee::groups::handshakes,
        super::e2ee::external::external_commit,
        super::e2ee::spaces::dm_group,
        super::e2ee::annotations::annotate,
        super::e2ee::annotations::remove,
        super::e2ee::annotations::list,
        super::e2ee::upkeep::self_update,
        super::e2ee::upkeep::leave,
        super::e2ee::upkeep::rejoin,
        super::e2ee::upkeep::problem,
        super::e2ee::upkeep::members,
        super::e2ee::welcomes::list_welcomes,
        super::e2ee::welcomes::delete_welcome,
        super::e2ee::welcomes::tree,
        super::e2ee::welcomes::group_info,
        super::auth::logout,
        super::push::config,
        super::trust::endpoints::challenge,
        super::trust::endpoints::token,
        super::trust::endpoints::status,
        super::trust::pages::pass,
        super::push::mobile::register_mobile,
        super::push::policy::get_rules,
        super::push::policy::put_rules,
        super::push::subscriptions::list_devices,
        super::push::subscriptions::register_device,
        super::push::subscriptions::remove_device,
        super::push::peer_wake::accept,
        super::push::peer_wake::forget,
        super::push::peer_wake::request,
        super::sessions::account_sessions,
        super::media_cookie::media_cookie,
        super::sessions::revoke_session,
        super::sessions::sign_out_others,
        super::sessions::session_notice,
        super::sessions::dismiss_session_notice,
        super::config_shares::create_share,
        super::config_shares::list_shares,
        super::config_shares::get_share,
        super::config_shares::delete_share,
        super::users::profile,
        super::social_policy::social_policy,
        super::social_policy::update_social_policy,
        super::profile_posts::list,
        super::social_feed::social_feed,
        super::profile_posts::get_post,
        super::profile_posts::media::get_media,
        super::profile_posts::create,
        super::profile_posts::edit,
        super::profile_posts::delete_post,
        super::profile_posts::follow,
        super::profile_posts::unfollow,
        super::profile_posts::following,
        super::profile_posts::followed_accounts,
        super::profile_posts::channels::rss,
        super::profile_posts::channels::room_rss,
        super::profile_posts::rss,
        super::profile_posts::mutes::list,
        super::profile_posts::mutes::set,
        super::profile_posts::mutes::unset,
        super::profile_posts::notices::list,
        super::profile_posts::notices::mark_read,
        super::profile_posts::replies::context,
        super::profile_posts::polls::vote,
        super::profile_posts::polls::close,
        super::profile_posts::reactions::put_reaction,
        super::profile_posts::reactions::delete_reaction,
        super::profile_posts::reactions::saved,
        super::profile_posts::tags::search,
        super::profile_posts::tags::tags,
        super::profile_posts::tags::follow_tag,
        super::profile_posts::tags::unfollow_tag,
        super::profile_posts::remote::read,
        super::profile_posts::remote::follow,
        super::profile_posts::remote::unfollow,
        super::profile_posts::remote::following,
        super::users::card,
        super::users::search,
        super::servers::list_my_servers,
        super::servers::create_server,
        super::servers::get_server,
        super::servers::moderators_without_two_factor,
        super::servers::server_available,
        super::servers::get_invite,
        super::servers::invite_metadata,
        super::servers::get_invite_code,
        super::servers::search_servers,
        super::servers::guest_access,
        super::servers::list_members,
        super::member_search::search_members,
        super::servers::mentions,
        super::servers::list_interacted,
        super::servers::join_server,
        super::servers::leave_server,
        super::servers::update_server,
        super::place_features::update_server_features,
        super::place_features::update_channel_features,
        super::servers::delete_server,
        super::passwords::list_passwords,
        super::passwords::create_password,
        super::passwords::revoke_password,
        super::passwords::revoke_links_of,
        super::invites_pause::pause_invites,
        super::invites_pause::resume_invites,
        super::onboarding::get_onboarding,
        super::onboarding::put_onboarding,
        super::onboarding::reprompt,
        super::onboarding::members::agree_rules,
        super::onboarding::members::put_answers,
        super::onboarding::members::guide::pick_channels,
        super::onboarding::members::guide::see_welcome,
        super::onboarding::members::guide::complete_todo,
        super::onboarding::members::proof::prove_device,
        super::onboarding::members::check_onboarding,
        super::onboarding::waiting::list_waiting,
        super::onboarding::waiting::admit,
        super::onboarding::waiting::restore_quarantine,
        super::onboarding::waiting::admit_all,
        super::onboarding::waiting::hold,
        super::automations::list_automations,
        super::automations::leaderboard::get_leaderboard,
        super::member_notes::list_member_notes,
        super::member_notes::add_member_note,
        super::member_notes::delete_member_note,
        super::member_notes::warn_member,
        super::automations::leaderboard::member_counters,
        super::automations::leaderboard::set_leaderboard_hidden,
        super::automations::list_runs,
        super::automations::try_automation,
        super::automations::get_automation,
        super::automations::create_automation,
        super::automations::update_automation,
        super::automations::delete_automation,
        super::automations::take_over_automation,
        super::automations::pause_automations,
        super::automations::set_role_memory,
        super::tickets::list,
        super::automations::post_role_panel,
        super::commands::list,
        super::commands::run,
        super::reminders::create,
        super::reminders::list,
        super::reminders::snooze,
        super::reminders::delete,
        super::tickets::get_ticket,
        super::tickets::claim,
        super::tickets::close,
        super::tickets::reopen,
        super::tickets::add_person,
        super::tickets::remove_person,
        super::passwords::codes::set_invite_code,
        super::passwords::codes::remove_invite_code,
        super::passwords::get_standing_invite,
        super::passwords::make_standing_invite,
        super::passwords::delete_standing_invite,
        super::system_messages::get_system_messages,
        super::system_messages::update_system_messages,
        super::upload_expiry::get_upload_expiry,
        super::upload_expiry::set_upload_expiry,
        super::servers::create_channel,
        super::servers::update_channel,
        super::servers::delete_channel,
        super::categories::create_category,
        super::categories::rename_category,
        super::categories::delete_category,
        super::categories::reorder_layout,
        super::separators::create_separator,
        super::separators::update_separator,
        super::separators::delete_separator,
        super::servers::kick_member,
        super::timeouts::set_timeout,
        super::timeouts::remove_timeout,
        super::presence::my_presence,
        super::presence::put_presence,
        super::profiles::get_profile,
        super::profiles::patch_profile,
        super::profiles::delete_profile,
        super::profiles::put_profile_avatar,
        super::profiles::delete_profile_avatar,
        super::avatars::put_my_avatar,
        super::avatars::delete_my_avatar,
        super::avatars::get_avatar,
        super::rich_embeds::delete_rich_embed,
        super::link_previews::link_previews,
        super::link_previews::link_preview_image,
        super::gifs::search_gifs,
        super::gifs::trending_gifs,
        super::gifs::gif_file,
        super::avatars::get_animated,
        super::avatars::put_server_icon,
        super::avatars::delete_server_icon,
        super::profiles::reset_member_profile,
        super::profiles::unlock_member_profile,
        super::guest_voice::disconnect_guest,
        super::guest_voice::mute_guest,
        super::guest_voice::unmute_guest,
        super::servers::ban_member,
        super::servers::unban_member,
        super::servers::list_bans,
        super::audit::list_audit,
        super::servers::grant_admin,
        super::servers::revoke_admin,
        super::servers::transfer_admin,
        super::servers::set_admin_perms,
        super::servers::set_everyone_perms,
        super::servers::create_role,
        super::servers::reorder_roles,
        super::servers::confirm_role_order,
        super::servers::set_role_display,
        super::servers::follow_role_order,
        super::servers::update_role,
        super::servers::delete_role,
        super::servers::assign_role,
        super::servers::unassign_role,
        super::servers::list_channel_perms,
        super::servers::set_channel_perm,
        super::servers::clear_channel_perm,
        super::servers::category_perms::list_category_perms,
        super::servers::category_perms::set_category_perm,
        super::servers::category_perms::clear_category_perm,
        super::servers::category_perms::sync_channel_perms,
        super::guest_chat::status,
        super::guest_chat::post,
        super::guest_chat::pause,
        super::room_guests::status,
        super::room_guests::post,
        super::widgets::list,
        super::widgets::create,
        super::widgets::update,
        super::widgets::framing,
        super::widgets::open,
        super::widgets::metadata,
        super::widgets::forum::widget_forum_posts,
        super::widgets::view,
        super::widgets::locations,
        super::widgets::post,
        super::widgets::guest_access,

        super::bulk::bulk_messages,
        super::messages::channel_messages,
        super::messages::send_channel_message,
        super::messages::thread_messages,
        super::messages::send_thread_message,
        super::threads::channel_threads,
        super::threads::dm_threads,
        super::messages::dm_messages,
        super::messages::send_dm,
        super::messages::forward_plain,
        super::messages::delete_message,
        super::bulk_delete::bulk_delete,
        super::bulk_delete::list_jobs,
        super::bulk_delete::cancel_job,
        super::scheduled::list,
        super::notices::list,
        super::notices::seen,
        super::scheduled::create,
        super::scheduled::patch,
        super::scheduled::send_now,
        super::scheduled::delete,
        super::messages::edit,
        super::messages::message_lookup,
        super::messages::message_locations,
        super::place_locations::place_locations,
        super::place_locations::suggest_channel_links,
        super::place_locations::suggest_dm_links,
        super::place_locations::channel_location,
        super::place_locations::server_location,
        super::messages::search,
        super::messages::unreads,
        super::messages::unread_count,
        super::messages::mark_read,
        super::messages::mark_read_batch,
        super::messages::mark_unread,
        super::reactions::add_reaction,
        super::reactions::remove_reaction,
        super::reactions::list_reactors,
        super::giveaways::get_giveaway,
        super::giveaways::end_giveaway,
        super::giveaways::reroll_giveaway,
        super::presses::press_component,
        super::follows::manage::create_follow,
        super::follows::manage::list_follows,
        super::follows::manage::list_followers,
        super::follows::manage::update_follow,
        super::follows::manage::delete_follow,
        super::follows::manage::remove_follower,
        super::follows::publish_message,
        super::follows::unpublish_message,
        super::pins::pin_message,
        super::pins::unpin_message,
        super::pins::channel_pins,
        super::pins::dm_pins,
        super::embeds::delete_embed,
        super::preview_images::preview_image,
        super::polls::get_poll,
        super::polls::vote,
        super::polls::retract_vote,
        super::polls::add_option,
        super::polls::close_poll,
        super::polls::reopen_poll,
        super::polls::list_voters,
        super::webhooks::list_webhooks,
        super::webhooks::create_webhook,
        super::webhooks::update_webhook,
        super::webhooks::reset_token,
        super::webhooks::delete_webhook,
        super::webhooks::execute,
        super::webhooks::webhook_info,
        super::webhooks::edit_hook_message,
        super::webhooks::delete_hook_message,
        super::webhooks::list_outgoing,
        super::webhooks::create_outgoing,
        super::webhooks::update_outgoing,
        super::webhooks::reset_secret,
        super::webhooks::delete_outgoing,
        super::webhooks::list_deliveries,
        super::webhooks::test_outgoing,
        super::dms::list_dms,
        super::dms::open_dm,
        super::dms::close_dm,
        super::seal::put_dm_seal,
        super::seal::jobs::start_job,
        super::seal::jobs::get_job,
        super::seal::jobs::list_jobs,
        super::blocks::list_blocks,
        super::blocks::blocked_usernames,
        super::blocks::block_user,
        super::blocks::unblock_user,
        super::friends::list_friends,
        super::friends::summary,
        super::friends::mark_seen,
        super::friends::list_requests,
        super::friends::send_request,
        super::friends::cancel_request,
        super::friends::accept_request,
        super::friends::deny_request,
        super::friends::friendship,
        super::friends::remove_friend,
        super::friends::get_privacy,
        super::friends::patch_privacy,
        super::inbox::list_inbox,
        super::inbox::read_item,
        super::inbox::read_all,
        super::media::upload_media,
        super::media::download_media,
        super::media::delete_media,
        super::admin::get_settings,
        super::brand::get_brand,
        super::announcements::active,
        super::announcements::dismiss,
        super::brand::get_asset,
        super::reports::forms::get_forms,
        super::reports::create_report,
        super::reports::list_reports,
        super::reports::list_groups,
        super::reports::server_open,
        super::reports::my_open,
        super::reports::get_report,
        super::reports::list_events,
        super::reports::patch_report,
        super::reports::add_note,
        super::reports::escalate,
        super::reports::bulk_resolve,
        super::reports::list_mutes,
        super::reports::mute_reporter,
        super::reports::unmute_reporter,
        super::reports::export::export_reports,
        super::health::health,
        super::health::ready,
        super::metrics::scrape,
        super::instance::instance,
        super::network::network_self,
        super::instance::well_known,
        super::instance::jwks,
        super::oauth::keys::oauth_jwks,
        super::oauth::discovery::openid_configuration,
        super::oauth::discovery::authorization_server,
        super::oauth::userinfo::user_info,
        super::oauth::userinfo::user_info_form,
        super::oauth::userinfo::provider_avatar,
        super::oauth::authorize::authorize,
        super::oauth::authorize::authorize_form,
        super::oauth::logout::request_logout,
        super::oauth::logout::request_logout_form,
        super::oauth::logout::review_logout,
        super::oauth::logout::confirm_logout,
        super::applications::logout_deliveries,
        super::oauth::authorize::push_authorization,
        super::oauth::token::oauth_token,
        super::oauth::register::register_oauth_client,
        super::oauth::introspect::introspect_token,
        super::oauth::introspect::revoke_application_token,
        super::oauth::device::device_authorization,
        super::oauth::device::approval::review_device,
        super::oauth::device::approval::decide_device,
        super::oauth::servers::approved_servers,
        super::oauth::servers::approved_member,
        super::oauth::requests::authorization_request,
        super::oauth::requests::decide_authorization,
        super::instance::assertion,
        super::forum::config::get,
        super::forum::config::patch,
        super::forum::posts::list,
        super::forum::posts::create,
        super::forum::posts::state,
        super::forum::edit::patch,
        super::forum::relocate::move_post,
        super::forum::relocate::share,
        super::forum::wiki::list,
        super::forum::wiki::edit,
        super::forum::wiki::hide,
        super::forum::wiki::restore,
        super::forum::notifications::list,
        super::forum::notifications::unread,
        super::forum::interactions::vote,
        super::forum::interactions::clear_vote,
        super::forum::interactions::follow,
        super::forum::interactions::unfollow,
        super::forum::interactions::engagement,
        super::forum::posts::answer,
        super::forum::posts::clear_answer,
        super::forum::tags::create,
        super::forum::tags::patch,
        super::forum::tags::delete,
        super::forum::moderators::list,
        super::forum::moderators::add,
        super::forum::moderators::remove,
        super::letters::list,
        super::letters::counts,
        super::letters::keys::own,
        super::letters::keys::publish,
        super::letters::keys::lookup,
        super::letters::sealed::send,
        super::letters::mixed::send,
        super::letters::forward::send,
        super::letters::mixed::file,
        crate::fed::mixed::keys,
        super::letters::sealed::file,
        super::reports::letters::report,
        super::letters::rules::get,
        super::letters::rules::save,
        super::letters::drafts::drafts_list,
        super::letters::drafts::draft_save,
        super::letters::drafts::draft_delete,
        super::letters::create,
        super::letters::get,
        super::letters::set_timer,
        super::letters::reply,
        super::letters::mark_read,
        super::letters::accept,
        super::letters::ignore,
        super::letters::archive,
        super::letters::trash,
        super::letters::restore,
        super::letters::pin,
        super::letters::mute,
        super::letters::leave,
        super::letters::rejoin,
        super::instance::p2p_binding,
        super::instance::ice,
        crate::relay::stream::relay_ticket,
        crate::relay::stream::relay_stream,
        crate::ws::handler,
        crate::ws::group_handler,
        crate::sfu::signal::sfu_socket,
        crate::peerjs::about,
        crate::peerjs::new_id,
        crate::peerjs::challenge,
        crate::peerjs::socket,
    ),
    components(schemas(
        super::ApiErrorBody,
        super::social_feed::FeedKind,
        crate::seasons::Season,
        super::giveaways::GiveawayState,
        super::presses::PressReq,
        super::notices::Notice,
        super::automations::AutomationRun,
        super::automations::AutomationRuns,
        super::automations::leaderboard::Leaderboard,
        super::member_notes::MemberNote,
        super::member_notes::MemberNoteReq,
        super::member_notes::WarnMemberReq,
        super::automations::leaderboard::MemberCounter,
        super::automations::leaderboard::LeaderboardEntry,
        super::automations::leaderboard::LeaderboardHidden,
        super::automations::TryReq,
        super::automations::DryCondition,
        super::automations::DryAction,
        super::automations::DryRunBody,
        super::notices::NoticeKind,
        super::notices::NoticePage,
        super::notices::NoticesSeenReq,
        crate::automations::press::FeedbackBody,
        crate::automations::press::FeedbackKind,
        crate::automations::press::FeedbackJump,
        crate::automations::press::FeedbackSpan,
        super::link_previews::LinkPreviewsReq,
        super::link_previews::LinkPreview,
        super::upload_expiry::UploadExpiry,
        super::upload_expiry::ExpiryMode,
        super::upload_expiry::UploadExpiryState,
        super::upload_expiry::KeptSpace,
        super::upload_expiry::Extended,
        super::pings::Ping,
        super::pings::ThreadPings,
        super::pings::GroupMention,
        super::pings::GroupPing,
        super::member_search::MemberSort,
        super::media::stored::PhotoDetails,
        super::reports::GroupBy,
        super::reports::export::Format
    )),
    servers((url = "/", description = "The instance serving this document")),
    modifiers(&Bearer, &Busy, &AuditReason, &Discriminators, &Permissions),
    info(
        title = "RChat API",
        version = env!("CARGO_PKG_VERSION"),
        description = "RChat is a self-hosted chat server: servers with text and voice channels, roles and per-channel permissions, threads, direct messages with calls, media uploads, link previews and search. This document covers version 1 of the REST API plus the `/.well-known` discovery documents.

**Versions.** `/api/v1/...` is version 1. `/api/...` without a version uses the latest version.

**Authentication.** Register or log in to get a session token and send it as `Authorization: Bearer <token>`. Endpoints marked with an optional security requirement also work without a token for guests, when the instance has guest access turned on (`guests_enabled` in `GET /api/v1/settings`); otherwise they answer 401. On endpoints that need a token, `401 Unauthorized` means the token is missing or unknown. When the token cannot be checked (the database is unavailable), any endpoint that reads it answers `503 {\"error\": \"Cannot check your session right now. Try again soon\"}`: keep the token and retry. Servers may opt in to guest text and voice when enabled by the site. Password-protected servers additionally need a guest grant from `POST /api/v1/servers/{name}/guest_access`, sent in the `X-Guest-Grant` header (comma-separated, up to 100 grants).

**Audit reasons.** A request that changes something may say why in an `X-Audit-Reason` header (percent-encoded UTF-8, at most 300 characters). Every server audit log entry the request writes keeps it as `reason` in its details.

**Names.** Server names and usernames are case-insensitive: they are matched by their lowercase form, and responses carry the lowercase `name`/`username` alongside `display_name`: a server's name in its original case, or the name a user shows, which starts as the username as registered and can change. Only usernames are used for mentions and sign-in.

**Timestamps** are Unix time in seconds unless a field says otherwise.

**Pagination.** List endpoints return a JSON array. When more items follow, the `X-Next-Cursor` response header holds an opaque cursor; pass it back as the `cursor` query parameter for the next page. The header is absent on the last page. Each endpoint lists its page size and limits.

**Rate limits.** Every `/api` route except `/api/v1/health` and `/api/v1/ready` shares a general per-client-IP bucket (`RATE_LIMIT_PER_SECOND`, default 10 per second, burst `RATE_LIMIT_BURST`, default 60). The `/.well-known` routes have their own general bucket of the same size, separate from the `/api` one. Register, login, OIDC start, callback and exchange, word hints, recovery challenges, recovery sign-in, password change, backup phrase changes, guest access, server name checks, config links, P2P identity bindings, P2P backup uploads and deletes, sending and exporting reports, and media upload also share a strict per-IP bucket (`RATE_LIMIT_STRICT_PER_SECOND`, default 2 per second, burst `RATE_LIMIT_STRICT_BURST`, default 30). Invite previews, joining a server and the webhook execution routes each have their own per-IP bucket (`RATE_LIMIT_INVITE_PER_SECOND` and `RATE_LIMIT_INVITE_BURST`, by default the strict bucket's size); with `REDIS_URL` set, the invite preview and join buckets count across copies. Exceeding a bucket answers `429 {\"error\": \"Too Many Requests! Wait for ns\", \"reason\": {\"kind\": \"rate\", \"retry_after\": n}}` with `Retry-After: n` (whole seconds, rounded up). Messages each account sends (channel, thread and DM messages, forwards and polls, and switches of encrypted storage, which post a system message), and guest text per client address, count in a bucket of `MESSAGE_RATE_BURST` (default 100) that refills `MESSAGE_RATE_PER_MINUTE` a minute (default 2400), across copies when `REDIS_URL` is set; past it the answer is `429 {\"error\": \"Sending too fast, try again in a moment\", \"reason\": {\"kind\": \"rate\", \"retry_after\": n}}` with `Retry-After`. Requests a person makes a few times a day at most (sign-ups, new display names, password changes, backup phrase changes, recovery, server name checks, new, renamed and deleted servers, server passwords, webhooks and their secrets and tests, config links, P2P backups and P2P bindings) are rare requests: each kind counts per account, or per client address for sign-ups and recovery, at most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day by default. Password and backup phrase changes count only once the current password or phrase is confirmed. Past them the answer is `429 {\"error\": \"You've done this too often. Try again later.\", \"reason\": {\"kind\": \"rate\", \"retry_after\": n}}` with `Retry-After`.

**Proof of work.** While `pow` is on in `GET /api/v1/settings`, the API asks for a trust token: get a challenge with `POST /api/v1/pow/challenge`, solve it, trade the solution at `POST /api/v1/pow/token`, and send the token in `X-Trust-Token` on every request (callers without a session also send their `X-Trust-Client` id, 16 random bytes as 22 base64url characters, the same on every request). The puzzle (`s256`): `seed = SHA-256(\"rchat-pow-seed1\\0\" + challenge)` over the challenge string as it was sent; a try is `SHA-256(\"rchat-pow1\" + seed + i + n)` with the sub-puzzle index `i` as one byte and the nonce `n` as 8 bytes little endian; it wins when the first 8 bytes of the hash, read big endian, are below `target`; each of the `k` sub-puzzles needs its own winning nonce; `nonces` is the lowercase hex of each nonce's 8 little-endian bytes, in order. A request without an accepted token answers `429` with `X-Trust-Required: general` or `signin` and `Retry-After`: solve for that kind and send the request again. `X-Trust-Remaining` says what a token has left and `X-Trust-Renew: 1` that it is time for the next one. `GET /api/v1/pow/status` reads a token's state. Reference solvers are in the repository: the `rchat-pow` command (`crates/pow`), `scripts/pow/solve.mjs` and `scripts/pow/solve.py`.

**Errors.** Errors raised by the API come as JSON `{\"error\": \"...\"}` (`ApiErrorBody`). Many also carry `reason`, an object for programs: `kind` says what happened (`off_site`: turned off for this site; `off_account`: turned off for your account; `off_server`: turned off in this server; `off_channel`: turned off in this channel; `off_app` and `app`: an app's setting or rule; `limit`: you reached a limit; `capacity`: the site is full right now; `invalid`: a value is wrong; `rate`: too many requests; `conflict`: someone else changed it or the name is taken; `sign_in`: the session ended; `ended` (a channel subscription ended), `unavailable`: the server can't do it right now; `perm`: you lack a permission, a rank or a membership here; `locked`: a moderator or staff locked it; `confirm`: confirm first; `forced`: this site requires it; `keys`: this site has no encryption key ready; `service`: a service the setting `control` needs is not running; `blocked`: a rule of the server's managers refused the message, whose own message is the body's `rule_message`; `encryption`: end-to-end encryption must catch up first, `control` says how, with the group's `epoch` and the committing `device` when they matter; `trust_required`: the request needs a trust token, `control` says which kind, see Proof of work), `control` names the setting or limit (for `confirm`, what to confirm), `retry_after` is the wait in seconds (also sent as the `Retry-After` header), `field` names the wrong value, `until` is when a lock ends (unix seconds), `channel` the channel a `confirm` opens, `problems` lists each wrong value of a config (`path`, `reason`) and `detail` says what in a value is wrong (for guard patterns too slow to check, the slowest). Status codes and `error` texts are the same with and without it. An error without `reason` is a denial about something you cannot open (a 404, a password-protected server's 401, `Unauthorized`, wrong sign-in details), the OpenID back-channel logout answer, whose shape its specification fixes, or an answer of an older server. When the database does not answer in time, an endpoint answers `503 {\"error\": \"Server busy, try again in a moment\", \"reason\": {\"kind\": \"unavailable\", \"retry_after\": 1}}` with `Retry-After: 1`: retry the request. Any other server error is `500 {\"error\": \"Something went wrong\", \"reason\": {\"kind\": \"unavailable\"}}`. Malformed JSON bodies are rejected by the framework with a plain-text 400, 415 or 422.

**Other instances.** Remote membership can be disabled for outgoing requests (`servers_out_off`), incoming requests (`servers_in_off`) or the current account (`account_not_allowed`). An instance policy can refuse a host (`host_not_allowed`, `host_refused`). A server can close to remote members (`server_closed`), require a listed host (`server_lists_only`), or ban a host or account (`host_banned`, `banned`). The account can reach its server limit (`remote_server_cap`) or the server its remote member limit (`remote_member_cap`). A name conflict (`name_taken_here`) or an unsupported encrypted room (`encrypted`) requires a change before joining. A peer may be unreachable (`unreachable`), temporarily stopped (`halted`), or at capacity (`busy`).

**Private servers stay hidden.** A password-protected server is indistinguishable from one that does not exist to anyone without access (membership, a valid guest grant, or the password where an endpoint takes one). Every endpoint that takes a server name answers both with the same `404 {\"error\": \"Server not found or wrong password\"}`; endpoints that take a password (`join`, `guest_access`, invites) answer a missing password with the same `401 {\"error\": \"Password required\"}` and a wrong one with that 404, and always hash the password, also for names that do not exist. Endpoints that take a channel or message id answer `404 {\"error\": \"Not found\"}` for ids that do not exist, that you cannot see (hidden channels, messages before your join without read history) or that belong to a server you cannot access. Bans are only reported (403) once access was proven. Servers people join with an invite (`join_mode` `invite`) and closed servers are hidden the same way, under a random key. While the instance's `server_joining` (`GET /api/v1/settings`) is `invites` or `nobody`, a server without a password is hidden in the same way from everyone who is not a member, signed in or not, and under `nobody` a missing password gets the 404 too. `GET /api/v1/servers/{name}/available` is the one deliberate existence check, because creating a server reveals the same.

**Realtime.** `GET /api/v1/ws` upgrades to a WebSocket. Clients send JSON frames tagged by `type` (`auth` first, with the token or without one for a guest, then `viewing`, `subscribe`, voice, call and `rtc_signal` frames) and receive JSON events tagged by `type` in snake_case (`message`, `message_updated`, `message_deleted`, `member_joined`, `presence_changed`, `read_updated`, `ping`, `ping_count`, `voice_state`, `call_state` and more; see `WsEvent` in `apps/server/src/ws/event.rs`). `ping` (`{username, ping: Ping}`) reaches only the pinged user's connections when someone mentions them; `ping_count` (`{username, scope, pings, pings_until, mention_until, thread_pings}`, same fields as a `GET /api/v1/unreads` item) gives a scope's unseen pings after some were removed. `@everyone`, `@here` and role mentions send no per-user event: the `message` event carries `group_mentions`, each client decides whether the message addresses it (member, online, holds the role). `group_pings_seen` (`{username, scope, message_ids}`) tells the user's connections that `POST /api/v1/inbox/read` or `POST /api/v1/inbox/read_all` marked those group mentions seen. A signed-in user is online while any of their connections is open, whatever server or page it shows (unless they appear offline), and goes offline about 10 seconds after the last one closes. Switching to appear offline hides them at once; coming back online is allowed a few times in a row, then about once per 10 seconds, and the last setting wins. An account keeps at most `WS_CONNECTIONS_PER_USER` connections (default 20; opening another closes the oldest with close code 4008), and opening them faster than `WS_CONNECT_BURST` / `WS_CONNECTS_PER_MINUTE` (counted per instance and across the cluster) closes the new one with code 4029. One client address keeps at most `WS_SOCKETS_PER_IP` connections per instance (default 200; past it the upgrade answers 429) and `WS_GUEST_SOCKETS_PER_IP` of them as guests (default 50; past it the guest connection closes with code 4029); an IPv6 /64 counts as one address. All guest connections of one instance together are capped at `WS_GUEST_SOCKETS_MAX` (default 2000, 0 turns guest connections off; past it the guest connection closes with code 4029). All connections of one copy together are capped at `WS_SOCKETS_MAX` (default no cap; past it the upgrade answers 503 with reason `capacity`, and `/api/v1/ready` answers 503 with `sockets: false`). A connection that sends no `auth` frame within 10 seconds closes with code 4001. `subscribe` frames are paced per connection by the number of servers they newly check (at most 100 servers per frame, 50 for guests); one past the pace waits and a later one replaces it. `voice_join` and `voice_leave` are paced per account (a few per second; the latest waits and wins), `call_start` and `call_accept` too (each on its own), and `rtc_signal` payloads are at most 20 KiB with a per-account byte budget (enough to negotiate with a full voice room twice at once); past these the server answers an `error` frame (`{message}`, plus the `reason` object of REST errors when the error has one). These paces count per server process. `voice_join` may carry `muted` and `deafened`, what the joiner says about its own mic and sound, and `voice_audio` (`{muted, deafened, camera, screen}`) changes them for the voice seat that connection holds (ignored without one), and says whether its camera is on (`camera`) and whether it shares its screen (`screen`); either is kept only where the sender may send it in that channel. Accounts, guests and voice frames may send it, paced per account on its own (a few per second; the latest waits and wins). Listeners of the channel get each change as `voice_audio` (`{server, channel_id, username, muted, deafened, camera, screen}`); the `voice_state` of the snapshot a connection gets on opening or subscribing lists the room's users not at the default in `audio`. `presence_changed` (`{server, username, online, online_count}`) reaches the connections viewing that server when a member's first connection opens or last one closes, and when members join, leave, are kicked or banned, and `GET /api/v1/unreads` lists the unread ones as `group_pings`. `layout_changed` (`{server, layout}`, a `ChannelLayout`) carries the new channel order, with only the channels each connection can see and only the categories holding one of them (all categories for people who manage channels); a connection that doesn't manage channels gets it only when the part it sees changed. A connection without read history of a channel gets no events about a thread whose root was sent before it joined: no replies, edits, reactions, deletions, link previews or typing there. In a server that keeps its members to itself, connections from outside get no `message_deleted` or `messages_deleted` ids of `join` and `leave` messages. Every `position` a client gets (channels and categories, in REST answers and events) counts only what that client can see, so it runs 0, 1, 2 and so on without gaps. `read_updated` (`{username, scope, last_read, pings_until}`) tells the reader's other connections that `POST /api/v1/read` (or, once per scope, `POST /api/v1/read/batch`) stored a position or marked pings seen; clients clear only pings with an id up to `pings_until` (0: none), so newer pings keep their badge. The REST operations below name the events they emit."
    ),
    tags(
        (name="scim",description="Directory provisioning and discovery"),
        (name = "Widgets", description = "Embeddable chat and voice channels"),
        (name = "Applications", description = "Register OAuth clients and manage their permissions, public identity, owners and credentials."),
        (name = "Auth", description = "Create accounts, sign in and out, recover with a backup phrase, and look up word-password hints."),
        (name = "Push", description = "Background notifications for devices that signed-in people opt in. The site publishes its application server key. Account routes manage the person's own rules and encrypted device registrations."),
        (name = "Account", description = "The signed-in user's own account: profile, preferences and password."),
        (name = "ActivityPub", description = "Discover remote accounts, follow public posts and manage the local account's interactions."),
        (name = "Users", description = "Public profiles of other users."),
        (name = "Servers", description = "Create, browse, join, leave and configure servers."),
        (name = "Apps", description = "Hosted workspaces, records, discussions, private marks and live signals."),
        (name = "Members", description = "Server member lists."),
        (name = "Moderation", description = "Kicks, bans, timeouts, server admins and the audit log. Each operation needs the matching server permission."),
        (name = "Roles", description = "Server roles: colored names with permission bits, assigned to members."),
        (name = "Channels", description = "Text and voice channels and their per-role or per-user permission overrides."),
        (name = "Offline", description = "Download message history for offline use."),
        (name = "Messages", description = "Channel messages, deletion, link previews and read state."),
        (name = "Threads", description = "Replies attached to a root message."),
        (name = "Scheduled messages", description = "Messages this site sends for you at a time you pick, in channels, threads and DMs. They reach only your own connections (`scheduled_updated`, `scheduled_removed`) and are checked again as you when they are sent."),
        (name = "Polls", description = "Polls posted as messages: votes, options, closing and voter lists. Counts reach clients through `poll_updated` events, never voter names."),
        (name = "Webhooks", description = "Incoming webhooks post into one text channel through a secret URL (no account, no bot user), with a WEBHOOK badge. Outgoing webhooks POST signed JSON events of a server to a URL, only when the instance allows them. Outgoing payloads look like `{id, webhook_id, type, server, created_at, data}`; verify `X-Webhook-Signature` (`sha256=` plus the hex HMAC-SHA256 of `<X-Webhook-Timestamp>.<raw body>` under the secret) and reject the request when `|now - X-Webhook-Timestamp|` is over 300 seconds. `X-Webhook-Delivery` stays the same across retries: use it as the idempotency key. Each try is built from current data as the webhook's owner may see it then: an edited message is sent with its current content, a message deleted before its delivery went out arrives as `message.deleted`, and nothing is sent once the owner lost access. The owner is whoever created the webhook or last changed what it receives (URL, events, turning it on, a new secret; for incoming webhooks a new URL or another channel). Events: `message.created` and `message.updated` (`data.message`), `message.deleted` (`data.channel_id`, `thread_root_id`, `ids`), `member.joined` (`data.user`), `member.left` (`data.username`, `kicked`, `banned`), `reaction.added` and `reaction.removed` (`data.message_id`, `channel_id`, `emoji`, `user`, `count`), `poll.ended` (`data.message`), and `ping` from the test button."),
        (name = "Direct messages", description = "One-to-one conversations, including the conversation with yourself."),
        (name = "Letters", description = "Recipient-scoped hosted Letters with local delivery and host-keyed instance-to-instance jobs."),
        (name = "Forums", description = "Hosted forum configuration, tags and post summaries for forum channels."),
        (name = "Blocking", description = "Users you blocked: they can not DM, call or ping you, and you can hide their messages."),
        (name = "Friends", description = "Friends, friend requests, and the privacy settings for DMs and requests."),
        (name = "Inbox", description = "Recent notifications in one list: mentions, replies, reactions, group mentions and friend requests, with read state."),
        (name = "Mesh", description = "Pair devices with authorized spaces and upload delayed messages."),
        (name = "Media", description = "File uploads attached to messages, and downloads."),
        (name = "Encryption", description = "Jobs that store a place's earlier messages encrypted, or its encrypted messages plain again."),
        (name = "End-to-end encryption", description = "Encryption identities, devices and KeyPackages of accounts that encrypt their DMs end to end."),
        (name = "Search", description = "Message and server search."),
        (name = "Invites", description = "Invite link previews."),
        (name = "Realtime", description = "The WebSocket gateway for live events, presence, voice and calls, and the PeerJS signaling for peer-to-peer connections when the instance serves it itself."),
        (name = "Reports", description = "Reports to a server's moderators and to the instance: the forms people fill in, sending a report, and reading and handling reports."),
        (name = "Instance", description = "Instance discovery, public settings, identity assertions for federation, P2P identity bindings for account badges and ICE servers for peer-to-peer connections."),
        (name = "Operations", description = "Private monitoring on the application listener."),
        (name = "Trust", description = "Proof of work: the challenge a client solves and the trust token the solution buys."),
        (name = "Health", description = "Liveness and readiness probes for load balancers and orchestrators."),
    )
)]
pub struct ApiDoc;

/// The site administration routes. No route serves this document: the served one leaves them
/// out, so nothing an instance answers says that such routes exist.
#[derive(OpenApi)]
#[openapi(
    paths(
        crate::infrastructure::domains::manage::admin_add_domain,
        crate::infrastructure::domains::manage::admin_edit_domain,
        crate::infrastructure::domains::manage::admin_disable_domain,
        crate::infrastructure::domains::verify::admin_check_domain,
        crate::infrastructure::hidden::admin_hidden_mirrors,
        crate::infrastructure::hidden::admin_verify_hidden,
        crate::infrastructure::cards::ens::admin_resolve_ens,
        crate::infrastructure::domains::providers::admin_domain_sso,
        crate::infrastructure::domains::admin::admin_domains,
        crate::infrastructure::domains::admin::admin_domain,
        crate::infrastructure::admin_infrastructure,
        crate::infrastructure::admin_update_infrastructure,
        crate::infrastructure::cards::renew,
        crate::infrastructure::placement::admin::placement_groups,
        crate::infrastructure::placement::admin::create_placement_group,
        crate::infrastructure::placement::admin::placement_group,
        crate::infrastructure::placement::admin::patch_placement_group,
        crate::infrastructure::placement::admin::delete_placement_group,
        crate::infrastructure::placement::admin::placement_servers,
        crate::infrastructure::placement::admin::place_server,
        crate::infrastructure::placement::admin::list_copies,
        crate::infrastructure::placement::admin::get_copy,
        crate::fed::api::fed_hosts,
        crate::fed::reports::fed_reports,
        crate::fed::reports::fed_report,
        crate::fed::reports::patch_fed_report,
        crate::fed::api::fed_action,
        crate::fed::rooms::hidden::admin_fed_rooms,
        crate::fed::rooms::hidden::admin_fed_room_hides,
        crate::fed::rooms::hidden::admin_fed_room_action,
        crate::fed::servers::management::server_policies,
        crate::fed::servers::management::put_server_policy,
        crate::fed::servers::management::delete_server_policy,
        super::site_admins::list,
        super::site_admins::grant,
        super::site_admins::actions::manage,
        super::site_admins::revoke,
        super::admin::patch_settings,
        super::admin::get_config,
        super::config_file::admin_config_reload,
        super::config_file::admin_config_export,
        super::admin::gated_counts,
        super::admin::get_report_forms,
        super::admin::put_report_forms,
        super::admin::list_reports,
        super::admin::report_groups,
        super::admin::reports_open,
        super::admin::export_reports,
        super::admin::resolve_reports,
        super::admin::list_report_mutes,
        super::admin::mute_reporter,
        super::admin::unmute_reporter,
        super::admin::create_server_for,
        super::admin::overview,
        super::access_profiles::admin_profile_catalog,
        super::sso_rules::admin_sso_rules,
        super::sso_rules::admin_sso_rules_update,
        super::access_profiles::admin_profiles,
        super::access_profiles::admin_profile_create,
        super::access_profiles::admin_profile,
        super::access_profiles::admin_profile_update,
        super::access_profiles::admin_profile_delete,
        super::access_profiles::admin_profile_archive,
        super::access_profiles::admin_profile_unarchive,
        super::access_profiles::admin_profile_members,
        super::access_profiles::admin_profile_move,
        super::access_profiles::admin_profile_jobs,
        super::access_profiles::admin_profile_job,
        super::access_profiles::admin_profile_pause,
        super::access_profiles::admin_profile_resume,
        super::access_profiles::admin_user_policy,
        super::access_profiles::admin_user_policy_update,
        super::access_profiles::admin_user_profile,

        super::e2ee::upkeep::admin_problems,
        super::e2ee::compliance::export,
        super::bridge::list_publications,
        super::bridge::remove_publication,
        crate::server_plugins::admin_list,
        crate::server_plugins::admin_switch,
        super::admin::list_users,
        super::passwords::codes::admin_set_invite_code,
        super::admin::list_servers,
        super::admin::delete_server,
        super::admin::ban_user,
        super::admin::delete_user,
        super::admin::remove_phrase,
        super::admin::user_servers,
        super::admin::delete_message,
        super::admin_users::reset_password,
        super::admin_users::protection_counts::counts,
        super::admin_users::protections::more_time,
        super::admin_users::protections::reset_two_factor,
        super::admin_users::sign_out,
        super::admin_users::get_account,
        super::admin_users::create_account,
        super::registration::admin::registration_codes,
        super::registration::admin::create_registration_code,
        super::registration::admin::get_registration_code,
        super::registration::admin::edit_registration_code,
        super::registration::admin::revoke_registration_code,
        super::registration::admin::registration_accounts,
        super::admin_users::add_to_server,
        super::instance_audit::list,
        super::trust::admin::get_pow,
        super::network::admin_network,
        super::trust::admin::patch_pow,
        super::trust::admin::rotate,
        super::trust::admin::pow_stats,
        super::staff_audit::staff_view,
        super::brand::put_asset,
        super::brand::delete_asset,
        super::encryption::admin_status,
        super::encryption::post_rotate,
        super::oauth::keys::rotate_provider_keys,
        super::oauth::admin_scope::admin_list_applications,
        super::applications::moderation::admin_review_application,
        super::applications::moderation::admin_moderate_application,
        super::applications::proxy::admin_proxy_applications,
        super::applications::proxy::admin_create_proxy_application,
        super::applications::proxy::admin_update_proxy_application,
        super::applications::proxy::admin_delete_proxy_application,
        super::applications::proxy::admin_test_proxy_application,
        super::oauth::admin_scope::admin_allow_admin_scope,
        super::oauth::admin_scope::admin_disallow_admin_scope,
        super::encryption::put_backed_up,
        super::seal::put_required,
        super::seal::put_server_forced,
        super::seal::put_copies,
        super::announcements::list,
        super::announcements::schedule,
        super::announcements::remove,
    ),
    modifiers(&Bearer, &Busy, &AuditReason, &Discriminators, &Permissions),
    tags(
        (name = "Admin", description = "Site administration: settings, accounts, servers, reports to the instance, the instance audit log, branding, announcements and encryption keys. Every route answers 404 `Not found` to an account that is not a site administrator."),
    )
)]
pub struct AdminDoc;

impl ApiDoc {
    /// The served document with the admin routes and the realtime frames, as the client's types
    /// are generated from it (`assets/openapi.json`).
    pub fn full() -> utoipa::openapi::OpenApi {
        let mut doc = ApiDoc::openapi();
        doc.merge(AdminDoc::openapi());
        doc.merge(crate::ws::EventDoc::openapi());
        admin_fields(&mut doc);
        doc
    }
}

/// Adds the fields the served document leaves out because they would show who is a site admin.
fn admin_fields(doc: &mut utoipa::openapi::OpenApi) {
    let Some(RefOr::T(utoipa::openapi::Schema::Object(me))) = doc
        .components
        .as_mut()
        .and_then(|c| c.schemas.get_mut("Me"))
    else {
        return;
    };
    me.properties.insert(
        "is_site_admin".to_string(),
        RefOr::T(utoipa::openapi::Schema::Object(
            ObjectBuilder::new()
                .schema_type(Type::Boolean)
                .description(Some("Whether the account is the site administrator."))
                .build(),
        )),
    );
    me.required.push("is_site_admin".to_string());
}

/// The stack of the thread the served document is built on. An optimized build makes the whole
/// document in one frame of more than 2 MiB, and the frame grows with the routes.
const BUILD_STACK: usize = 64 * 1024 * 1024;

/// The served document, built once on a thread of its own, so no thread that starts the server
/// or answers a request holds that frame.
static SERVED: LazyLock<utoipa::openapi::OpenApi> = LazyLock::new(|| {
    crate::threads::run("api-document", BUILD_STACK, ApiDoc::openapi)
        .expect("a thread to build the API document")
});

async fn openapi_json() -> Json<&'static utoipa::openapi::OpenApi> {
    Json(&*SERVED)
}

fn swagger_on(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false" | "off" | "no")
    )
}

/// The document's routes. The document is built here, before any request asks for it.
pub fn routes(swagger_ui: Option<&str>) -> Router<AppState> {
    let served = LazyLock::force(&SERVED);
    let router = Router::new().route("/openapi.json", get(openapi_json));
    match swagger_on(swagger_ui) {
        true => {
            router.merge(SwaggerUi::new("/swagger-ui").url("/api/v1/openapi.json", served.clone()))
        }
        false => router,
    }
}

#[cfg(test)]
mod responses;

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::Value;
    use utoipa::OpenApi;

    use super::{AdminDoc, ApiDoc, swagger_on};
    use crate::api::auth::Me;
    use crate::db::AvatarKind;

    /// Less stack than building the served document takes.
    const SMALL_STACK: usize = 256 * 1024;

    #[test]
    fn the_routes_and_the_served_document_are_made_on_a_thread_too_small_to_build_it() {
        let paths = std::thread::Builder::new()
            .stack_size(SMALL_STACK)
            .spawn(|| {
                let _routes = super::routes(None);
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("runtime");
                let axum::Json(served) = runtime.block_on(super::openapi_json());
                served.paths.paths.len()
            })
            .expect("a thread")
            .join()
            .expect("the routes and the document");
        assert_eq!(paths, ApiDoc::openapi().paths.paths.len());
    }

    const NO_ERROR_RESPONSE: [(&str, &str, &str); 6] = [
        (
            "get",
            "/api/v1/health",
            "liveness only reports that the process answers; it is outside every rate limiter and cannot fail",
        ),
        (
            "get",
            "/api/v1/auth/words/{username}",
            "any username gets a word set, derived from the name without a database lookup",
        ),
        (
            "get",
            "/api/v1/settings",
            "public, no input; answers the cached settings and only the rate limiter can refuse it",
        ),
        (
            "get",
            "/api/v1/instance",
            "public, no input; answers the instance document and only the rate limiter can refuse it",
        ),
        (
            "get",
            "/.well-known/rchat",
            "same handler as GET /api/instance, with its own rate-limit bucket",
        ),
        (
            "get",
            "/.well-known/jwks.json",
            "public, no input; serves the in-memory signing keys and only the rate limiter can refuse it",
        ),
    ];

    /// Protected-site redirects and subrequests take no account or server lookup parameters.
    pub(crate) const PROXY_ROUTES: [(&str, &str, &str); 6] = [
        (
            "get",
            "/_rchat/proxy/auth/{kind}",
            "private subrequest from the configured reverse proxy",
        ),
        (
            "get",
            "/_rchat/proxy/start",
            "protected site's browser redirect to sign in",
        ),
        (
            "get",
            "/_rchat/proxy/callback",
            "protected site's OAuth callback, handled by the proxy",
        ),
        (
            "get",
            "/_rchat/proxy/sign_out",
            "clears the protected site's browser cookie",
        ),
        (
            "get",
            "/_rchat/proxy/denied",
            "access denied HTML page at the protected site",
        ),
        (
            "get",
            "/_rchat/proxy/needs_two_factor",
            "second factor HTML page at the protected site",
        ),
    ];

    const UNDOCUMENTED: [(&str, &str, &str); 2] = [
        (
            "get",
            "/api/v1/openapi.json",
            "serves this document itself, next to Swagger UI",
        ),
        (
            "get",
            "/api/v1/internal/bridge/link",
            "the link of the instance's own bridge process, which the reverse proxy never forwards",
        ),
    ];

    const ADMIN_REASON: &str =
        "site-admin only; site admins must stay hidden, so the public document leaves these out";

    const ROUTE_SOURCES: [(&str, &str); 33] = [
        ("", include_str!("metrics.rs")),
        ("", include_str!("brand.rs")),
        ("/scim", include_str!("scim.rs")),
        ("/api/v1", include_str!("mod.rs")),
        ("/api/v1", include_str!("social_policy.rs")),
        ("/api/v1", include_str!("profile_posts.rs")),
        ("/api/v1", include_str!("social_feed.rs")),
        ("/api/v1", include_str!("profile_posts/notices.rs")),
        ("/api/v1", include_str!("profile_posts/polls.rs")),
        ("/api/v1", include_str!("profile_posts/reactions.rs")),
        ("/api/v1", include_str!("profile_posts/remote.rs")),
        ("/api/v1", include_str!("../infrastructure/mod.rs")),
        (
            "/api/v1",
            include_str!("../infrastructure/stores/public.rs"),
        ),
        (
            "/api/v1",
            include_str!("../infrastructure/stores/tiers/warm.rs"),
        ),
        ("/api/v1", include_str!("../infrastructure/waku.rs")),
        (
            "/api/v1",
            include_str!("../infrastructure/stores/destinations.rs"),
        ),
        ("/api/v1", include_str!("../infrastructure/mesh.rs")),
        (
            "/api/v1",
            include_str!("../infrastructure/stores/handlers.rs"),
        ),
        (
            "/api/v1",
            include_str!("../infrastructure/placement/admin.rs"),
        ),
        ("/api/v1", include_str!("../fed/api.rs")),
        ("/api/v1", include_str!("../fed/lookup.rs")),
        ("/api/v1", include_str!("../fed/rooms.rs")),
        ("/api/v1", include_str!("../fed/rooms/hidden.rs")),
        ("/api/v1", include_str!("../activitypub/client.rs")),
        ("/api/v1", include_str!("../fed/reports/cases.rs")),
        ("/api/v1", include_str!("../fed/servers/management.rs")),
        ("/api/v1", include_str!("../fed/servers/member.rs")),
        ("/api/v1", include_str!("../fed/servers/files.rs")),
        ("/api/v1", include_str!("bulk.rs")),
        ("/api/v1", include_str!("health.rs")),
        ("/api/v1", include_str!("openapi.rs")),
        ("", include_str!("instance.rs")),
        ("", include_str!("../peerjs.rs")),
    ];

    const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

    pub(crate) fn registered_routes() -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (prefix, src) in ROUTE_SOURCES {
            // An external test module can be declared before the router.
            let source = src.replace("#[cfg(test)]\nmod tests;", "");
            let code = source.split("#[cfg(test)]").next().unwrap_or(&source);
            for chunk in code.split(".route(").skip(1) {
                let mut depth = 1;
                let mut end = chunk.len();
                for (i, c) in chunk.char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let call = &chunk[..end];
                let path = call.split('"').nth(1).expect("route path literal");
                let methods: Vec<&str> = METHODS
                    .into_iter()
                    .filter(|m| {
                        call.match_indices(&format!("{m}(")).any(|(i, _)| {
                            !call[..i]
                                .chars()
                                .next_back()
                                .is_some_and(|c| c.is_alphanumeric() || c == '_')
                        })
                    })
                    .collect();
                assert!(!methods.is_empty(), "no method for {path}");
                for method in methods {
                    out.push((method.to_string(), format!("{prefix}{path}")));
                }
            }
        }
        out.sort();
        out
    }

    fn documented_routes(doc: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (path, item) in doc["paths"].as_object().expect("paths") {
            for method in item.as_object().expect("path item").keys() {
                out.push((method.clone(), path.clone()));
            }
        }
        out.sort();
        out
    }

    /// The routes of the admin document.
    fn admin_routes() -> Vec<(String, String)> {
        documented_routes(&serde_json::to_value(AdminDoc::openapi()).expect("doc"))
    }

    fn text(value: &Value) -> bool {
        value.as_str().is_some_and(|s| !s.trim().is_empty())
    }

    fn schema_gaps(at: &str, schema: &Value, gaps: &mut Vec<String>) {
        if let Some(props) = schema["properties"].as_object() {
            for (name, prop) in props {
                let nested = ["allOf", "oneOf", "anyOf"].iter().any(|key| {
                    prop[*key]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| text(&p["description"])))
                });
                if !text(&prop["description"]) && !nested {
                    gaps.push(format!("{at}.{name}: no description"));
                }
            }
        }
        for key in ["allOf", "oneOf", "anyOf"] {
            if let Some(parts) = schema[key].as_array() {
                for (n, part) in parts.iter().enumerate() {
                    schema_gaps(&format!("{at}.{key}[{n}]"), part, gaps);
                }
            }
        }
    }

    fn doc_gaps(doc: &Value) -> Vec<String> {
        let mut gaps = Vec::new();
        if !text(&doc["info"]["description"]) {
            gaps.push("info: no description".to_string());
        }
        let declared: Vec<&str> = doc["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| text(&t["description"]))
            .filter_map(|t| t["name"].as_str())
            .collect();
        let paths = doc["paths"].as_object().expect("paths");
        for (path, item) in paths {
            for (method, op) in item.as_object().expect("path item") {
                let at = format!("{method} {path}");
                for key in ["summary", "description"] {
                    if !text(&op[key]) {
                        gaps.push(format!("{at}: no {key}"));
                    }
                }
                let tags: Vec<&str> = op["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if tags.is_empty() {
                    gaps.push(format!("{at}: no tag"));
                }
                for tag in tags.iter().filter(|t| !declared.contains(t)) {
                    gaps.push(format!("{at}: tag {tag} not declared with a description"));
                }
                for param in op["parameters"].as_array().into_iter().flatten() {
                    if !text(&param["description"]) {
                        gaps.push(format!("{at}: parameter {} undocumented", param["name"]));
                    }
                }
                let responses = op["responses"].as_object().expect("responses");
                for (status, res) in responses {
                    if !text(&res["description"]) {
                        gaps.push(format!("{at}: response {status} has no description"));
                    }
                }
                let errors = responses
                    .keys()
                    .any(|s| (s.starts_with('4') || s.starts_with('5')) && s != "429");
                let exempt = NO_ERROR_RESPONSE
                    .iter()
                    .any(|(m, p, _)| *m == method && *p == path);
                if !errors && !exempt {
                    gaps.push(format!("{at}: no error response besides 429"));
                }
            }
        }
        let schemas = doc["components"]["schemas"].as_object().expect("schemas");
        for (name, schema) in schemas {
            if !text(&schema["description"]) {
                gaps.push(format!("schema {name}: no description"));
            }
            schema_gaps(&format!("schema {name}"), schema, &mut gaps);
        }
        gaps
    }

    #[test]
    fn every_operation_and_schema_is_documented() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        let gaps = doc_gaps(&doc);
        assert!(gaps.is_empty(), "{} gaps:\n{}", gaps.len(), gaps.join("\n"));
    }

    #[test]
    fn every_admin_operation_and_schema_is_documented() {
        let doc = serde_json::to_value(AdminDoc::openapi()).expect("doc");
        let gaps = doc_gaps(&doc);
        assert!(gaps.is_empty(), "{}", gaps.join("\n"));
        let json = AdminDoc::openapi().to_pretty_json().expect("json");
        let found = non_ascii(&json);
        assert!(found.is_empty(), "non-ASCII text:\n{}", found.join("\n"));
    }

    /// Every admin route is under `/api/v1/admin/`, and each of its schemas that the served
    /// document also has is the same schema there.
    #[test]
    fn the_admin_document_adds_to_the_served_one() {
        let admin = serde_json::to_value(AdminDoc::openapi()).expect("doc");
        let served = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        for (_, path) in documented_routes(&admin) {
            assert!(path.starts_with("/api/v1/admin/"), "{path}");
        }
        let differ: Vec<&String> = admin["components"]["schemas"]
            .as_object()
            .expect("schemas")
            .iter()
            .filter(|(name, schema)| {
                let other = &served["components"]["schemas"][name.as_str()];
                !other.is_null() && other != *schema
            })
            .map(|(name, _)| name)
            .collect();
        assert!(differ.is_empty(), "{differ:?}");
        let ids = |doc: &Value| -> Vec<String> {
            doc["paths"]
                .as_object()
                .expect("paths")
                .values()
                .flat_map(|item| item.as_object().expect("path item").values())
                .filter_map(|op| op["operationId"].as_str().map(str::to_string))
                .collect()
        };
        let served_ids = ids(&served);
        let mut admin_ids = ids(&admin);
        assert!(admin_ids.iter().all(|id| !served_ids.contains(id)));
        let count = admin_ids.len();
        admin_ids.sort();
        admin_ids.dedup();
        assert_eq!(admin_ids.len(), count);
    }

    #[test]
    fn every_database_endpoint_lists_the_busy_answer() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        let mut operations = 0;
        for (path, item) in doc["paths"].as_object().expect("paths") {
            for (method, operation) in item.as_object().expect("path item") {
                let busy = &operation["responses"]["503"];
                let about = busy["description"].as_str().unwrap_or_default();
                match super::NEVER_BUSY.contains(&path.as_str()) {
                    true => assert!(!about.contains("Server busy"), "{method} {path}"),
                    false => {
                        operations += 1;
                        assert!(
                            about.contains("`Server busy, try again in a moment`")
                                && about.contains("`Retry-After`"),
                            "{method} {path}: {about}"
                        );
                    }
                }
            }
        }
        assert!(operations > 100, "{operations} operations");
        let me = &doc["paths"]["/api/v1/me"]["get"]["responses"]["503"];
        assert!(
            me["description"]
                .as_str()
                .is_some_and(|about| about.starts_with("The token could not be checked")
                    && about.contains(". Also `Server busy"))
        );
        let health = &doc["paths"]["/api/v1/health"]["get"]["responses"];
        assert!(health["503"].is_null());
        assert_eq!(
            crate::api::SERVER_BUSY,
            "Server busy, try again in a moment"
        );
    }

    #[test]
    fn the_document_is_valid_json_without_admin_routes() {
        let json = ApiDoc::openapi().to_pretty_json().expect("json");
        let doc: Value = serde_json::from_str(&json).expect("parse");
        assert!(doc["openapi"].as_str().is_some_and(|v| v.starts_with("3.")));
        assert!(doc["paths"].as_object().is_some_and(|p| !p.is_empty()));
        for (method, path) in admin_routes() {
            assert!(
                doc["paths"][&path].is_null(),
                "{method} {path} is documented, but {ADMIN_REASON}"
            );
        }
        assert!(doc["paths"]["/api/v1/settings"]["patch"].is_null());
        assert!(doc["paths"]["/api/v1/auth/oidc/exchange/confirmation"]["post"].is_object());
        for (name, schema) in doc["components"]["schemas"].as_object().expect("schemas") {
            assert!(
                schema["properties"]["is_site_admin"].is_null(),
                "{name} shows is_site_admin"
            );
        }
        let lower = json.to_lowercase();
        for leak in [
            "site admin",
            "site-admin",
            "is_site_admin",
            "/api/admin",
            "/api/v1/admin",
        ] {
            assert!(!lower.contains(leak), "{leak}");
        }
        if let Some(out) = crate::config::test_env("RCHAT_OPENAPI_OUT") {
            std::fs::write(out, json).expect("write");
        }
    }

    /// Every operation has its own `operationId`.
    #[test]
    fn operation_ids_are_unique() {
        let doc: Value = serde_json::to_value(ApiDoc::openapi()).expect("json");
        let mut seen = std::collections::BTreeMap::<&str, Vec<String>>::new();
        for (path, item) in doc["paths"].as_object().expect("paths") {
            for (method, op) in item.as_object().expect("path item") {
                if let Some(id) = op["operationId"].as_str() {
                    seen.entry(id).or_default().push(format!("{method} {path}"));
                }
            }
        }
        let twice: Vec<_> = seen.into_iter().filter(|(_, ops)| ops.len() > 1).collect();
        assert!(twice.is_empty(), "{twice:?}");
    }

    /// Every `$ref` of the document names a schema it defines.
    #[test]
    fn every_reference_resolves() {
        fn refs<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
            match value {
                Value::Object(map) => {
                    for (key, inner) in map {
                        match (key.as_str(), inner) {
                            ("$ref", Value::String(to)) => found.push(to),
                            _ => refs(inner, found),
                        }
                    }
                }
                Value::Array(items) => items.iter().for_each(|item| refs(item, found)),
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
            }
        }
        let doc: Value = serde_json::to_value(ApiDoc::openapi()).expect("json");
        let mut found = Vec::new();
        refs(&doc, &mut found);
        assert!(!found.is_empty());
        let missing: Vec<&str> = found
            .into_iter()
            .filter(|to| {
                to.strip_prefix("#/components/schemas/")
                    .is_none_or(|name| doc["components"]["schemas"][name].is_null())
            })
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// The REST reference of the docs site is built from `docs/generated/openapi.json`, which
    /// must be this document. `RCHAT_DOCS_WRITE=1` writes it (`just src docs-refs`).
    #[test]
    fn the_docs_site_has_the_current_document() {
        let json = format!("{}\n", ApiDoc::openapi().to_pretty_json().expect("json"));
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/generated/openapi.json");
        if crate::config::test_env("RCHAT_DOCS_WRITE").is_some() {
            std::fs::write(&file, &json).expect("write");
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed == json,
            "docs/generated/openapi.json is out of date: run `just src docs-refs`"
        );
    }

    /// `assets/openapi.json` is the full document, which the client's API types are generated
    /// from. `UPDATE_FIXTURES=1` writes it.
    #[test]
    fn the_generated_document_is_current() {
        let json = format!("{}\n", ApiDoc::full().to_pretty_json().expect("json"));
        let file =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/openapi.json");
        if crate::config::test_env("UPDATE_FIXTURES").is_some() {
            std::fs::write(&file, &json).expect("write");
        }
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed == json,
            "assets/openapi.json is out of date: run `UPDATE_FIXTURES=1 cargo test -p rchat-server openapi`, then `bun scripts/gen_api.ts`"
        );
        let doc: Value = serde_json::from_str(&json).expect("parse");
        let schemas = &doc["components"]["schemas"];
        for name in [
            "WsEvent",
            "ClientMsg",
            "AdminOverview",
            "Message",
            "ApiErrorBody",
        ] {
            assert!(schemas[name].is_object(), "{name}");
        }
        assert!(doc["paths"]["/api/v1/admin/overview"]["get"].is_object());
        assert_eq!(
            schemas["Me"]["properties"]["is_site_admin"]["type"],
            "boolean"
        );
        assert!(non_ascii(&json).is_empty());
    }

    /// Line and text of every non-ASCII character in `text`.
    fn non_ascii(text: &str) -> Vec<String> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| !line.is_ascii())
            .map(|(n, line)| format!("{}: {}", n + 1, line.trim()))
            .collect()
    }

    #[test]
    fn the_document_is_plain_ascii() {
        let json = serde_json::to_string_pretty(&ApiDoc::openapi()).expect("json");
        let found = non_ascii(&json);
        assert!(found.is_empty(), "non-ASCII text:\n{}", found.join("\n"));
    }

    /// Error messages, WS payload text and every other string the server writes come from
    /// the code outside the test modules, so all of that code is plain ASCII.
    #[test]
    fn server_code_is_plain_ascii() {
        // The legacy forward origin parser input, the bidi controls the name check rejects, and
        // the spoiler reader (line ends as the client reads them, internal markers never sent).
        const ESCAPES_ALLOWED: &[&str] = &[
            ".split_once(\" \\u{b7} \")",
            "matches!(c, '\\u{200E}' | '\\u{200F}'",
            "rest.contains(['\\r', '\\u{2028}', '\\u{2029}'])",
            "(c.is_whitespace() && c as u32 != 0x85) || c == '\\u{feff}'",
            "pub const OPEN: char = '\\u{E000}';",
            "pub const CLOSE: char = '\\u{E001}';",
        ];
        fn non_ascii_escapes(text: &str) -> Vec<String> {
            text.lines()
                .enumerate()
                .filter(|(_, line)| !ESCAPES_ALLOWED.iter().any(|ok| line.contains(ok)))
                .filter(|(_, line)| {
                    line.split("\\u{").skip(1).any(|rest| {
                        let hex = rest.split('}').next().unwrap_or("");
                        u32::from_str_radix(&hex.replace('_', ""), 16).is_ok_and(|c| c > 0x7f)
                    })
                })
                .map(|(n, line)| format!("{}: {}", n + 1, line.trim()))
                .collect()
        }
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("read src") {
                let path = entry.expect("entry").path();
                let name = path.file_name().and_then(|n| n.to_str());
                match path.extension().and_then(|e| e.to_str()) {
                    _ if name == Some("tests") || name == Some("tests.rs") => {}
                    _ if path.is_dir() => walk(&path, found),
                    Some("rs") => {
                        let src = std::fs::read_to_string(&path).expect("read");
                        let code = &crate::api::test_util::non_test_code(&src);
                        found.extend(
                            non_ascii(code)
                                .into_iter()
                                .chain(non_ascii_escapes(code))
                                .map(|line| format!("{}:{line}", path.display())),
                        );
                    }
                    _ => {}
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "non-ASCII text:\n{}", found.join("\n"));
    }

    #[test]
    fn every_registered_route_is_documented() {
        let registered = registered_routes();
        let admin = admin_routes();
        assert!(!admin.is_empty());
        for route in &admin {
            assert!(
                registered.contains(route),
                "{route:?} is in the admin document but not registered"
            );
        }
        let skipped = |m: &str, p: &str| {
            admin
                .iter()
                .any(|(am, ap)| (am.as_str(), ap.as_str()) == (m, p))
                || UNDOCUMENTED
                    .iter()
                    .chain(&PROXY_ROUTES)
                    .any(|(um, up, _)| (*um, *up) == (m, p))
        };
        let expected: Vec<(String, String)> = registered
            .iter()
            .filter(|(m, p)| !skipped(m, p))
            .cloned()
            .collect();
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        let documented = documented_routes(&doc);
        let missing: Vec<_> = expected
            .iter()
            .filter(|r| !documented.contains(r))
            .collect();
        let extra: Vec<_> = documented
            .iter()
            .filter(|r| !expected.contains(r))
            .collect();
        assert!(
            missing.is_empty(),
            "registered but not documented: {missing:?}"
        );
        assert!(extra.is_empty(), "documented but not registered: {extra:?}");
    }

    async fn answer(
        client: &reqwest::Client,
        base: &str,
        method: &str,
        path: &str,
        n: usize,
    ) -> u16 {
        let method = reqwest::Method::from_bytes(method.to_uppercase().as_bytes()).expect("method");
        client
            .request(method, format!("{base}{path}"))
            .header(
                "x-forwarded-for",
                format!("10.{}.{}.{}", n >> 16 & 255, n >> 8 & 255, n & 255),
            )
            .send()
            .await
            .expect("answer")
            .status()
            .as_u16()
    }

    #[tokio::test]
    async fn every_route_answers_on_both_prefixes() {
        use crate::config::AppConfig;
        use crate::server::client_ip::ProxyTrust;
        use crate::server::route_builder::{api_router, resolve_versions};
        let (state, path) = crate::api::test_util::temp_state("both_prefixes").await;
        let mut config = AppConfig::without_frontend();
        config.proxy_trust = ProxyTrust::ANY;
        const UNROUTED: u16 = 418;
        let app = resolve_versions(
            api_router(&config, state.clone())
                .fallback(|| async { axum::http::StatusCode::IM_A_TEAPOT }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await;
        });
        let client = reqwest::Client::new();
        let routes: Vec<(String, String)> = registered_routes()
            .into_iter()
            .filter_map(|(m, p)| Some((m, p.strip_prefix("/api/v1/")?.to_string())))
            .collect();
        assert!(routes.len() > 100, "{} routes", routes.len());
        let mut wrong = Vec::new();
        for (i, (method, rest)) in routes.iter().enumerate() {
            let rest = rest
                .split('/')
                .map(|seg| match seg.starts_with('{') {
                    true => "1",
                    false => seg,
                })
                .collect::<Vec<_>>()
                .join("/");
            let pinned = answer(&client, &base, method, &format!("/api/v1/{rest}"), 2 * i).await;
            let latest = answer(&client, &base, method, &format!("/api/{rest}"), 2 * i + 1).await;
            if pinned == UNROUTED || pinned == 405 || pinned != latest {
                wrong.push(format!("{method} {rest}: /api/v1 {pinned}, /api {latest}"));
            }
        }
        for unrouted in ["/api/v1/nope", "/api/nope", "/api/v1/v1/me"] {
            assert_eq!(
                answer(&client, &base, "get", unrouted, 0).await,
                UNROUTED,
                "{unrouted}"
            );
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        server.abort();
        crate::api::test_util::done(state, path).await;
    }

    #[test]
    fn me_serializes_is_site_admin() {
        let me = Me {
            has_password: true,
            two_factor: false,
            username: "alice".to_string(),
            display_name: "Alice".to_string(),
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            avatar_image: None,
            banner_color: None,
            bio: None,
            is_site_admin: true,
            appear_offline: false,
            reply_preference: None,
            password_kind: "text".to_string(),
            servers: Vec::new(),
            servers_more: false,
            servers_cursor: None,
            dms: Vec::new(),
            dms_more: false,
            dms_cursor: None,
            can_create_servers: true,
            password_temporary: None,
            delete_at: None,
            protections: Default::default(),
        };
        let value = serde_json::to_value(me).expect("me");
        assert_eq!(value["is_site_admin"], Value::Bool(true));
    }

    #[test]
    fn settings_schema_lists_profanity_targets() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        let schemas = &doc["components"]["schemas"];
        let settings = &schemas["Settings"]["properties"];
        assert!(settings["profanity_filter"].is_object());
        assert!(settings["profanity_targets"].is_object());
        for key in [
            "messages",
            "links",
            "usernames",
            "server_names",
            "channel_names",
            "role_names",
            "file_names",
            "bios",
            "channel_topics",
            "category_names",
        ] {
            assert!(
                schemas["ProfanityTargets"]["properties"][key].is_object(),
                "{key}"
            );
        }
        assert!(schemas["ProfanityTargets"]["properties"]["display_names"].is_null());
        for f in crate::api::features::Feature::ALL {
            assert_eq!(settings[f.key()]["type"], "boolean", "{f:?}");
        }
        assert!(settings["registration"].is_object());
        let text = serde_json::to_string(&schemas["Settings"]).expect("text");
        assert!(text.is_ascii());
    }

    #[test]
    fn the_error_body_documents_its_reason() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("doc");
        let schemas = &doc["components"]["schemas"];
        let body = &schemas["ApiErrorBody"];
        assert_eq!(body["required"], serde_json::json!(["error"]));
        assert!(body["properties"]["reason"].is_object());
        assert!(body["properties"]["rule_message"].is_object());
        let reason = &schemas["Reason"];
        assert_eq!(reason["required"], serde_json::json!(["kind"]));
        for field in [
            "kind",
            "control",
            "value",
            "retry_after",
            "field",
            "until",
            "channel",
        ] {
            assert!(reason["properties"][field].is_object(), "{field}");
        }
        let kinds: Vec<&str> = schemas["ReasonKind"]["enum"]
            .as_array()
            .expect("kinds")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            kinds,
            [
                "off_site",
                "off_account",
                "off_server",
                "off_channel",
                "off_app",
                "app",
                "limit",
                "capacity",
                "invalid",
                "rate",
                "conflict",
                "sign_in",
                "ended",
                "unavailable",
                "perm",
                "locked",
                "confirm",
                "forced",
                "keys",
                "service",
                "blocked",
                "encryption",
                "trust_required",
                "servers_out_off",
                "account_not_allowed",
                "host_not_allowed",
                "remote_server_cap",
                "servers_in_off",
                "host_refused",
                "server_closed",
                "server_lists_only",
                "host_banned",
                "banned",
                "name_taken_here",
                "remote_member_cap",
                "encrypted",
                "unreachable",
                "halted",
                "busy",
            ]
        );
        let about = doc["info"]["description"].as_str().expect("description");
        for kind in kinds {
            assert!(about.contains(&format!("`{kind}`")), "{kind}");
        }
        assert!(about.contains("`reason`") && about.contains("`Retry-After`"));
    }

    #[test]
    fn swagger_ui_flag() {
        for off in ["false", "0", " OFF ", "no"] {
            assert!(!swagger_on(Some(off)), "{off}");
        }
        for on in [None, Some("true"), Some("1"), Some("")] {
            assert!(swagger_on(on), "{on:?}");
        }
    }
}
