---
title: Site administration
description: The admin page of the instance and what each section changes.
sidebar:
  order: 12
---

To create the first site admin, run `server user create <name>` on an empty instance before opening sign-up. With open registration, the first account created by sign-up, a provider or SCIM also becomes the site admin. Site admins open **Site administration** from the server rail. Ordinary members cannot see who administers the site.

| Section         | What it holds                                                                                                                                                                                                                              |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Overview        | Counts of accounts and servers, the sign-up choice, accounts with temporary passwords and a summary of the server config.                                                                                                                  |
| Features        | The site switches, grouped as Accounts, Servers, Other instances, Privacy, Messages and files, Calls, P2P, Safety, Widgets, Encryption and This site's app. Turn off all P2P turns off P2P, P2P attachments and P2P backups in one change. |
| Other instances | [Connected instances](/docs/run/other-instances/), their services, last contact, connection problems, blocks and retries.                                                                                                                  |
| Branding        | Instance name, app name, short name, about text, links, the sign-in note, the instances the app suggests, images, and announcements.                                                                                                       |
| Users           | Accounts: Create Account, New Temporary Password, Sign Out Everywhere, Remove Backup Phrase, Add to Server, Ban Site-wide and Delete User.                                                                                                 |
| Applications    | [Connected services](/docs/run/applications/), application registration, proxy applications, personal tokens and access reviews.                                                                                                           |
| Security        | Required account protections, setup deadlines and counts of accounts in each state.                                                                                                                                                        |
| Encryption      | Storage encryption, key status and key rotation.                                                                                                                                                                                           |
| Servers         | Every server's channels, roles, members and bans. Also the default servers new accounts join, creating a server for an account, and the built-in server.                                                                                   |
| Audit log       | What the site admin and the server config changed, newest first.                                                                                                                                                                           |
| Reports         | Reports sent to the instance, newest first. Open a report to inspect the reported content as sent and update the report's status. An encrypted DM message shows Verified when the text matches what the author's device sent.              |
| Config          | The settings and limits of the server config, marked Pinned or Differs, and this copy's database pools and index builds.                                                                                                                   |
| Danger zone     | Delete a message for everyone by message id.                                                                                                                                                                                               |

Each row of Features names the corresponding setting, for example `FEATURE_DOCS` for Documentation under This site's app. The [settings reference](/docs/reference/settings/) marks every setting the page can change with "Also on the admin page". A value set in `.env.local` applies at the next start, and an unchanged one leaves the page's choice. Settings listed in `SETTINGS_PINNED` follow the file at every start and are read-only on the page.

Use [Access profiles, Registration codes and Site admins](/docs/run/access-profiles/) to set group limits, issue sign-up links and change who administers the instance. **Config** also previews changes to the instance's access file.

Changes reach open apps at once through the `settings_changed` event.

## Account requirements

In **Security**, choose whether authenticator codes or backup phrases are required for site admins or everyone. Both requirements start off. Set up the required protections on a site admin account first. The site refuses changes that leave no admin able to sign in and meet the requirements.

The setup period defaults to 72 hours. Set it to 0 for immediate enforcement. Select **Setting up** or **Limited** to list accounts. Counts can be up to a minute old. In **Users**, open an account and choose **Give more time** to extend a deadline up to 30 days from today.

**Reset two-factor** signs the person out everywhere and removes their authenticator, recovery codes and remembered devices. Their backup phrase stays in place. If no site admin can sign in, use the [account recovery commands](/docs/run/accounts-cli/#account-recovery).

For one hosted server, **Server settings → Safety → Require two-factor for moderators** limits moderator permissions until the person sets up an authenticator. Roles can also require two-factor individually.

## Fun effects

Under **Features > Messages and files**, **Fun effects** turns seasonal rain, confetti and hidden commands on or off for every account and guest of the site. It starts on. Managers of a server find the same switch on the server's **Features** page, and each P2P room has its own.

Effects run on each device and send nothing to the server. `FUN_SEASONS` in the environment limits the celebrations that play: `all`, or a comma list of their ids. A start with an unknown id fails and prints the ids.

## Background notifications

Under **Features > Messages and files**, **Push notifications** lets people enroll their browsers. The site switch starts on. Each account chooses which devices enroll and whether previews appear on each device. Turn off **Message previews** to keep notifications content-free across the site.

**Browser push services** restricts delivery to the HTTPS relay origins you list. Leave **Browser push services** empty to accept public browser relays. **Config** shows the relay origins that registered devices currently use. Set **Push service contact** to an operator email such as `mailto:admin@chat.example` or to a public HTTPS contact page. When **Push service contact** is empty, the server falls back to `PUBLIC_URL` if configured.

The server creates and retains a VAPID signing key at first start. Operators can also supply `PUSH_VAPID_KEY` in the environment. Back up the signing key with the site. The site can set relay lifetimes, urgency, payload size and delivery limits independently of the alert choices people make for their own accounts.

**Peer wake notifications** lets an account's enrolled devices receive a generic alert from an accepted peer. The signed request carries an opaque destination. The site limits requests per sender and per receiving account, and the worker sends a generic content-free alert for both DMs and rooms. An operator can turn these requests off while leaving hosted Web Push enabled.

### Mobile notification services

Enable **Mobile push notifications** for a signed app you distribute. Configure the provider credentials on the server before restarting. Each service accepts device tokens issued to the matching application.

- For Apple, set `PUSH_APNS_CREDENTIALS` to JSON with `team_id`, `key_id`, `topic` (the app bundle identifier) and the PEM `private_key`. Set `sandbox` to `true` for a development provisioning profile. Set `RCHAT_APNS_ENVIRONMENT` to `development` or `production` before running `just src mobile-init ios`. Enable Push Notifications for the host app. Provision the app group for both the host app and the `.push-service` extension.
- For Android, set `PUSH_FCM_CREDENTIALS` to the service-account JSON for the Firebase project with the Cloud Messaging API enabled. Set `RCHAT_FCM_CONFIG` to the absolute path of the project's Android client configuration file before running `just src mobile-init android` and keep `RCHAT_FCM_CONFIG` set for `just src android-build`. The config's package name must match the signed app. If you change the Tauri application identifier, set `RCHAT_ANDROID_PACKAGE` to match.

Keep the provider signing credentials on the server. The Android client configuration contains the application's public project identifiers. The stock Android build includes the Firebase client only when a project configuration is supplied. Mobile delivery requires both a matching configured app and an explicit opt-in on the phone.
