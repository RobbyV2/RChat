---
title: Workspace apps
description: Add forms, boards and shared documents to a hosted server, check their permissions and recover from a change.
sidebar:
  order: 16
---

Members of a hosted server can open **Workspace apps** from the server menu or the command palette while viewing a channel there. The site switch is `FEATURE_WORKSPACE_APPS`. Turning it off keeps the installed definitions, records and document history. The site stops serving them until the switch is on again.

Apps are unavailable to guests, people still waiting to join and timed-out members. A server that requires encrypted storage or uses an end-to-end encrypted space cannot open apps. By default the site database holds the app data. Include every app database in the site's [database backups](/docs/run/backups-and-upgrades/).

## Choose where new apps store records

Leave `APPS_DATABASE_URL` unset to use the primary database. To separate record and document storage, provide a persistent SQLite file or a PostgreSQL URL for an empty database. For several databases, use comma-separated destinations. A label before an equals sign identifies a placement group’s choice, for example `school=/srv/rchat/apps/school.db,club=/srv/rchat/apps/club.db`. All copies that serve the same shard must see the same database. Use PostgreSQL across machines.

New installations select a least-used eligible database and keep that assignment. Definitions, membership checks and access decisions stay on the primary. A missing or replaced database stops access to its apps. Changing the destination list does not move existing records. Back up the primary and the data databases together and test restoring them together. Pending account deletion can temporarily suspend access to the affected shard while the jobs worker removes that account’s data.

`APPS_PARTITIONS` accepts `0` (the default), `8`, `16`, `32` or `64`. A fresh separate PostgreSQL database uses that many hash partitions per app table. Changing the setting leaves existing layouts alone. Keep apps that need record privileges, links, discussions, retention rules or definition upgrades on the primary. A separate database rejects unsupported operations.

When [proof of work](/docs/run/proof-of-work/) is enabled, installing a workspace uses the create class. A record query uses the read class even though its filters travel in a POST body. XLSX imports use the upload class. Saving records, posting replies, granting access and applying or previewing a data import use the write class.

## Review permissions after upgrading

**Roles and administrators that held Manage channels now also have Manage apps.** The upgrade applies this change once. Full administrators retain all permissions. Existing custom permission sets without Manage channels do not gain the new bit. Check the affected roles and administrators in server settings. Revoke Manage apps wherever the person only needs to manage channels. Changing Manage channels later does not change Manage apps.

Manage apps allows installation, editing, pausing and removal. A manager still has to pass each collection's own read and write rules. Review the rules before installing an app, especially rules for private answers and any role bound to administrators or to every member.

## Install and check an app

1. Open **Server settings → Workspace apps → Add app**.
2. Start with Board, Classroom, Sheet, Forms, Forum, Office or Poll. You can also start from scratch or import a template.
3. Check the app ID, author, collections, fields and rules. The author's name in a template is unverified. Use the preview and rule tester to check what people can do.
4. Choose **Review installation**, then **Install app**. Try the same workflow as a regular member before sharing it with the server.

The editor accepts definition-only `.rchat-app` packages and share strings. A signed package adds the publisher check described below. Saving a template leaves out records and version history. A CSV or JSON download contains the visible records on the current filtered page. Each server can hold up to 32 installations, including those awaiting final removal.

The review identifies actions, triggers, plugin requirements and automatic deletion. An action runs isolated WebAssembly with the caller’s permissions. It can propose changes to the declared collections. Preview the proposed changes before confirming them. Triggers run once per matching event within the original write transaction. A failure cancels the batch. Browser plugins require a compatible local package and separate approval. A missing required plugin prevents opening the app.

## Add an app to a direct message

In the conversation menu, open **DM apps**. Continuing requires an explicit choice to use apps without end-to-end encryption. A conversation that already uses encrypted storage or end-to-end encryption cannot accept an app. The device also checks its own encryption preference before showing the workspace.

Both participants can manage up to five apps in a direct message. The other participant must open an installed app before they can use its records. A block or a change to the conversation's privacy settings stops normal access. DM apps cannot use server roles or record grants.

To enable encryption, remove the apps first. If normal access is unavailable, either participant can choose **Remove all DM apps** and confirm **Delete all app data**. This permanently removes access for both people. The jobs worker clears data from separate app databases. Messages stay in the conversation.

## Use apps on a peer server

The server settings overview offers Board and Poll for shared public text channels. These use the peer server’s signed event history. Everyone who can read that history can see the app records. Use a hosted app for record-level privacy, documents, custom definitions or actions.

## Share a record

In the builder's **Rules** tab, add a record privilege such as `view`. A read rule of `author == me || me.can("view")` admits the author and members granted that privilege on that record. A manager who can see the record can grant access to a specific member, set an expiry or revoke it. Grants never override a field's visibility rule. Granting a privilege by itself has no effect until a rule uses it.

Use **Record replies** to allow discussion by all readers, the author or app managers. You can also make a discussion read-only or turn it off. A star or read mark belongs to the member who set it.

To let someone grant the same access to another member, enable regranting on their grant. Choose cascading revocation to remove grants that depend on it. A record invitation can be redeemed under **Use a record invitation**. Treat its code as private. End unused invitations.

## Share between apps

`FEATURE_APP_LINKS` is off by default. Both owners must review and approve what each link can send and who can read it at its destination. The source collection must admit the named link and explicitly emit to it. Only fields visible to both the writer and link can cross. The destination must accept those fields through its own create rule. Changes to either app’s revision require a new review.

Remote links additionally require federation and an allowed peer on each side. The receiving instance signs its description of the audience. RChat cannot independently verify how another operator handles a copy. Pausing or ending a link stops new deliveries. Records already sent remain under the receiving app’s rules.

## Give a remote account access

Remote membership is separate from copying records between apps. Leave `FEATURE_APPS_REMOTE` off unless you need it. Both sites must enable federation, workspace apps and remote membership, allow the other site and establish its identity. The app must use the primary database.

1. The server owner opens **Remote member access**, enables remote access for the server and approves an exact `username@host` for the app. Choose the app roles to grant. The member gets no server membership or built-in administrator role.
2. Give that person the app’s HTTPS origin, installation number and the names of collections, documents or actions they can use. Their instance does not receive a copy of the full app definition.
3. The member opens Workspace apps while signed in to their own site and reviews the destination and qualified account name before joining. The sites exchange signed requests for the selected app. Their browser sends requests to their own site.

Each signed-in session has a separate five-minute lease. The client renews it while the app is visible. An owner can revoke one grant or turn off remote access for the server and clear all its remote grants. Revocation immediately stops access at the app’s home. The jobs worker retries the notice until the other instance acknowledges it.

## Transfer data

**Export or import data** can export records beyond the current page. It checks each collection against your current read permissions. Exported records omit the author's identity, original timestamps and record versions. Keep exported files private. Anyone with a copy can read it.

Managers can choose **Definition and visible data** to copy a checked definition and the records they can see into one unsigned archive. On an installation with the same app ID, match collections and fields, read the access changes and losses and choose **Check with server**. Different versions need the original definition. The destination keeps its own schema and permissions. The source stays active.

An exact member address can map to your signed-in destination account with your approval. Save the local former-member report to keep unmatched labels, or map that column to plain text. The file limit is 20 MiB. Grants, document histories, replies and marks stay at the source.

For an import, choose CSV, JSON or an unsigned `.rchat-app` data package. Review the preview before applying it. The server first validates the entire batch and rolls the preview back. Applying creates the records under your account in one transaction. A refused row cancels the batch. Import at most 500 rows and 2 MiB of mapped data at a time. References between imported rows must resolve without cycles.

## Check a signed template

In **Templates**, choose one `.rchat-app` file or paste a share string containing the entire signed package. The builder checks the signature and the definition’s file hash on your device before it asks you to approve the publisher. A signature proves which key signed the package. Anyone can put a name in the author field.

1. Ask the publisher for their SHA-256 key fingerprint through a separate channel you trust.
2. Compare the entire fingerprint with the one under **Check the publisher key**. If you cannot confirm a match, choose **Cancel import**.
3. Check the trust box and choose **Approve publisher for this import**. The verified key badge belongs to this package. Choose **Load unsigned copy into editor** to make a draft.
4. Review the draft’s rules and permissions before installing or updating it. The draft, installed app and any new export carry no proof of the original publisher’s identity. Keep the original file if you need its signature later.

For template authors, the archive contains exactly three files. Put the suite-prefixed public key in `app.json` as `author.key` in unpadded base64url. The canonical `manifest.json` lists the SHA-256 hash of the exact `app.json` bytes. The `SIGNATURE` file holds the raw, suite-prefixed `h1` signature over the manifest bytes. The builder rejects packages with assets, extra files or a different signing format.

Each signed import needs approval. After you approve a key, the builder rejects unsigned templates and different keys for that app ID in the same workspace for the rest of this session. This check also applies to share strings. It does not change saved publisher pins. Data packages remain unsigned and use **Export or import data**.

## Work with documents

Office includes documents, spreadsheets and slides. The editor also supports plain text and drawing fields. **Edit live** checks for concurrent changes while the editor is visible. Disjoint changes can merge automatically. Overlapping edits require review. Save a named version before replacing a workbook or restoring an older version. If someone has edited the record since you opened it, reload it before retrying your change.

XLSX exchange requires a server that can start the isolated spreadsheet worker and apply its operating-system limits. Import sends the selected workbook to that worker. The upload limit is the smaller of the account's limit and 16 MiB. The converted cells and other inline record fields must fit together in 1 MiB. Import keeps tab names, cell inputs and formulas. It discards formatting, comments, charts, macros and images.

Apps can declare live signals. Members can open the signals panel to send and receive them under the app's rules. A signal includes the sender's name and stays available for five seconds. Copies with a shared Redis bus and active frame encryption relay signals to each other. Otherwise each copy delivers signals locally. Save information that must reach everyone in a record.

## Change or remove an app

Use **Edit** to prepare a newer version of the same app. Review permission changes, affected records and new indexes before saving. Approval expires after 15 minutes and applies only to that exact update. The previous definition stays available for rollback for up to 30 days, until a record or document is saved, or until another upgrade replaces it. Back up before a substantial change.

Use **Storage and retention** to inspect collection usage. Preview a rule before applying it. A one-time cleanup removes up to 128 matching records. A standing rule repeats in the background. Both permanently delete records and their document versions. A rollback cannot recover deleted data.

In a server, **Pause** hides an app from members and prevents access to its records. **Resume** makes it available again. **Remove** starts a 30-day grace period. Choose **Undo removal** before the deadline to recover it. After the deadline the site purges the app, its records and its document versions.
