---
title: Access profiles and registration codes
description: Set account limits, issue sign-up links, change site administrators and apply a configuration file.
sidebar:
  order: 12
---

Open **Site administration** from the server rail. Use an access profile for people who need the same account limits across the instance. Use [roles](/docs/use/channels-and-roles/) to control what members can do inside one server.

## Create a profile

1. Open **Access profiles → New profile**. Give it a private name, such as Class. Only the optional public label and message appear in account settings.
2. Choose the restrictions. For example, turn off starting DMs and writing to existing DMs separately if students should only write in channels.
3. To limit membership, list the allowed servers and choose which to join automatically. Include every automatic join in the allowed list.
4. Select **Create profile**. Assign it in **Users**, on a registration code or through [sign-on rules](/docs/run/sso/#assign-access-profiles-at-sign-in).

When editing a profile, review **Server memberships** before saving. You can apply membership changes to new accounts only or include existing accounts.

To move a group, choose **Move accounts** from the profile or registration code. Leave **Keep existing server memberships** selected to preserve their memberships. Clearing it can remove people from servers outside the new list. Servers they created are kept. The move skips site admins and accounts managed by the config file.

## Issue a registration code

In **Registration codes**, choose **Change sign-up** to control whether everyone needs a code. Open registration accepts optional codes. Closed and single sign-on modes disable password registration, including codes.

1. Choose **New code**. Select a profile that permits password sign-in. Add any extra servers the new accounts should join.
2. Review **Uses** and **Expires**. Leave **Custom code** blank for a generated four-word code.
3. Select **Create code**. Copy the code, web link or app link before closing the dialog. This is the only time the full value appears. Share it privately.

Open the code again to see the accounts it created. **Revoke** stops further sign-ups. It leaves existing accounts in place.

On the instance host, the following commands require codes and issue one for up to 30 people joining the Class profile within seven days. Create the profile first.

```sh
server signup codes
server code create --profile Class --uses 30 --expires-in 7d
server code list
```

Use `server code revoke <id>` with the numeric ID from the list. Reserve `--site-admin` for a person who should have full control of the instance. Such a code has a single use and expires after 24 hours by default.

## Change the administrators

Under **Site admins**, choose **Add site admin**, **Revoke** or **Stop being a site admin**. A role change signs the affected account out. With the usual minimum of one, another administrator must be able to sign in before the last usable administrator can leave.

On the host, run `server admin list` to check the roster. Use `server admin grant <name>` to give an existing account site administration or `server admin revoke <name>` to remove it. When the config file controls the roster exclusively, change the file.

## Manage access in a file

Start with [the example configuration](https://github.com/RobbyV2/RChat/blob/main/deploy/rchat.toml.example) or choose **Config → Export TOML**. Select **Include accounts** to export account assignments. Keep the file private. Set `RCHAT_CONFIG` to its path on each copy of the instance.

```sh
server config check --file /etc/rchat/rchat.toml
server config apply --file /etc/rchat/rchat.toml
```

Check the warnings and account IDs before applying. Names stay bound to their original accounts. To review the same changes from the admin page, choose **Config → Reload config file** on the copy with the updated file, then **Apply config file**.

The file locks the items it manages. Removing the file does not release the locks. Applying a file containing only `version = 1` releases all file locks and revokes file-managed codes. Review changes in **Audit log**.
