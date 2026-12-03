---
title: Site administration
description: The admin page of the instance and what each section changes.
sidebar:
  order: 12
---

The first account of an instance is its site admin. That account opens Site administration from the button of that name in the server rail. Nothing in the app shows anyone else that an account is the site admin.

| Section     | What it holds                                                                                                                                                                                                             |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Overview    | Counts of accounts and servers, the sign-up choice, accounts with temporary passwords and a summary of the server config.                                                                                                 |
| Features    | The site switches, grouped as Accounts, Servers, Privacy, Messages and files, Calls, P2P, Safety, Widgets, Encryption and This site's app. Turn off all P2P turns off P2P, P2P attachments and P2P backups in one change. |
| Branding    | Instance name, app name, short name, about text, links, the sign-in note, the instances the app suggests, images, and announcements.                                                                                      |
| Users       | Accounts: Create Account, New Temporary Password, Sign Out Everywhere, Remove Backup Phrase, Add to Server, Ban Site-wide and Delete User.                                                                                |
| Servers     | Every server with its channels, roles, members and bans. Also the default servers new accounts join, creating a server for an account, and the built-in server.                                                           |
| Audit log   | What the site admin and the server config changed, newest first.                                                                                                                                                          |
| Reports     | Reports sent to the instance, newest first. Open one to see the reported content as it was sent and set its status. An encrypted DM message shows Verified when its text is what the author's device sent.                |
| Config      | The settings and limits of the server config, marked Pinned or Differs, and this copy's database pools and index builds.                                                                                                  |
| Danger zone | Delete a message for everyone, by its id.                                                                                                                                                                                 |

Each row of Features names its setting, for example `FEATURE_DOCS` for Documentation under This site's app. The [settings reference](/docs/reference/settings/) marks every setting the page can change with "Also on the admin page". A value set in `.env.local` applies at the next start, and an unchanged one leaves the page's choice. Settings listed in `SETTINGS_PINNED` follow the file at every start and are read-only on the page.

Changes reach open apps at once through the `settings_changed` event.

## Background notifications

Under **Features > Messages and files**, **Push notifications** lets people enroll their browsers. The site switch starts on. Each account chooses its devices and whether previews may appear there. Turn off **Message previews** to keep notifications content-free across the site.

**Browser push services** restricts delivery to the HTTPS relay origins you list. Leave it empty to accept public browser relays. **Config** shows the relay origins that registered devices currently use. Set **Push service contact** to an operator email such as `mailto:admin@chat.example` or to a public HTTPS contact page. When it is empty, the server uses its configured `PUBLIC_URL` as the contact if one is available.

The server creates and retains a VAPID signing key at first start. Operators can also supply `PUSH_VAPID_KEY` in the environment. Back up the signing key with the site. The site can set relay lifetimes, urgency, payload size and delivery limits independently of the alert choices people make for their own accounts.

**Peer wake notifications** lets an account's enrolled devices receive a generic alert from an accepted peer. The signed request carries an opaque destination. The site limits requests per sender and per receiving account, and the worker sends the same content-free alert for DMs and rooms. An operator can turn these requests off while leaving hosted Web Push enabled.

### Mobile notification services

Enable **Mobile push notifications** for a signed app you distribute. Configure its credentials on the server before restarting. Each service accepts device tokens issued to the matching application.

- For Apple, set `PUSH_APNS_CREDENTIALS` to JSON with `team_id`, `key_id`, `topic` (the app bundle identifier) and the PEM `private_key`. Set `sandbox` to `true` for a development provisioning profile. Set `RCHAT_APNS_ENVIRONMENT` to `development` or `production` before running `just src mobile-init ios`. Enable Push Notifications for the host app. Provision the app group for both the host app and its `.push-service` extension.
- For Android, set `PUSH_FCM_CREDENTIALS` to the service-account JSON for the Firebase project with the Cloud Messaging API enabled. Set `RCHAT_FCM_CONFIG` to the absolute path of the project's Android client configuration file before running `just src mobile-init android` and keep it set for `just src android-build`. Its package must match the signed app. If you change the Tauri application identifier, set `RCHAT_ANDROID_PACKAGE` to that package as well.

Keep the provider signing credentials on the server. The Android client configuration contains the application's public project identifiers. The stock Android build includes the Firebase client only when a project configuration is supplied. Mobile delivery requires both a matching configured app and an explicit opt-in on the phone.
