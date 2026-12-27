// Site admin actions. They show only in the hidden site admin's own session.

import { AppWindow, KeyRound, LogOut, Shield, UserPlus, UserRound } from 'lucide-react'
import { infrastructureRows, infrastructureSections } from '../admin/infrastructure'
import { isNotice } from '../system_messages'
import type { UserRef } from '../types'
import { isKeyedAuthor, isWebhookMessage } from '../webhooks'
import { signedIn, username, usernameStep } from './global'
import type { Action, ActionCtx } from './types'

// The person a site ban or phrase removal row is about: someone else on a member list row or
// on a row of the admin page's accounts, or the author of a message in a channel or DM.
const banned = ({ s, target }: ActionCtx): UserRef | null => {
  if (!signedIn(s) || !s.me?.is_site_admin) return null
  const u =
    target.kind === 'member'
      ? target.where === 'list' || target.where === 'admin'
        ? target.user
        : null
      : target.kind === 'message' &&
          !target.list.startsWith('t') &&
          !isNotice(target.message) &&
          !isWebhookMessage(target.message)
        ? target.message.author
        : null
  return u && u.username !== s.me.username && !isKeyedAuthor(u.username) ? u : null
}

// The account of a row of the admin page's accounts.
const listed = ({ s, target }: ActionCtx): UserRef | null =>
  signedIn(s) && s.me?.is_site_admin && target.kind === 'member' && target.where === 'admin'
    ? target.user
    : null

// That account, when it is not the admin's own.
const other = (ctx: ActionCtx): UserRef | null => {
  const u = listed(ctx)
  return u && u.username !== ctx.s.me?.username ? u : null
}

export const adminActions: Action[] = [
  {
    id: 'open_site_admin',
    title: 'Open site administration',
    scope: 'admin',
    icon: Shield,
    keywords: ['admin', 'features', 'users', 'servers', 'audit', 'reports'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin(),
  },
  ...infrastructureRows.map<Action>(({ section, label, keywords }) => ({
    id: section + '.open',
    title: 'Open ' + infrastructureSections[section].label + ' in site administration',
    scope: 'admin',
    icon: infrastructureSections[section].icon,
    keywords: [label, ...(keywords ?? [])],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin(section),
  })),
  {
    id: 'admin.codes',
    title: 'Registration codes',
    scope: 'admin',
    icon: KeyRound,
    keywords: ['signup', 'invite', 'join code'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('registration_codes'),
  },
  {
    id: 'admin.code_create',
    title: 'Create a registration code',
    secret: true,
    scope: 'admin',
    icon: KeyRound,
    keywords: ['signup', 'invite', 'join code'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('registration_codes', null, 'create_code'),
  },
  {
    id: 'admin.profiles',
    title: 'Access profiles',
    scope: 'admin',
    icon: UserRound,
    keywords: ['permissions', 'groups', 'restrictions', 'limits'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('profiles'),
  },
  {
    id: 'admin.profile_create',
    title: 'Create an access profile',
    scope: 'admin',
    icon: UserRound,
    keywords: ['permissions', 'group', 'restrict'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('profiles', null, 'create_profile'),
  },
  {
    id: 'admin.user_check',
    title: 'Check what someone can do',
    scope: 'admin',
    icon: UserRound,
    keywords: ['access profile', 'permissions', 'account', 'exceptions'],
    args: [usernameStep],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }, { value }) =>
      acct.store.getState().openAdmin('users', username(value), 'check_access'),
  },
  {
    id: 'admin.site_admins',
    title: 'Site admins',
    scope: 'admin',
    icon: Shield,
    keywords: ['grant', 'revoke', 'administrator'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('site_admins'),
  },
  {
    id: 'admin.site_admin_add',
    title: 'Add a site admin',
    scope: 'admin',
    icon: UserPlus,
    keywords: ['grant', 'administrator'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('site_admins', null, 'add_site_admin'),
  },
  {
    id: 'admin.security',
    title: 'Open security settings of the site',
    scope: 'admin',
    icon: Shield,
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('security'),
  },
  {
    id: 'admin.applications',
    title: 'Open applications in site administration',
    scope: 'admin',
    icon: AppWindow,
    keywords: ['oauth', 'clients', 'permissions'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('applications'),
  },
  {
    id: 'admin.pow',
    title: 'Open proof of work settings',
    scope: 'admin',
    icon: Shield,
    keywords: ['puzzle', 'trust'],
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('pow'),
  },
  {
    id: 'admin.network_check',
    title: 'Check the network and proxy',
    scope: 'admin',
    icon: Shield,
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('pow', null, 'network_check'),
  },
  {
    id: 'admin.pow_rotate',
    title: 'End all trust tokens',
    scope: 'admin',
    icon: KeyRound,
    danger: true,
    available: ({ s }) => signedIn(s) && s.me?.is_site_admin === true,
    run: ({ acct }) => acct.store.getState().openAdmin('pow', null, 'pow_rotate'),
  },
  {
    id: 'admin.reset_two_factor',
    secret: true,
    title: 'Reset two-factor',
    scope: 'admin',
    icon: KeyRound,
    danger: true,
    targets: ['member'],
    order: 488,
    available: ctx => {
      const account = other(ctx)
      return !!account && 'two_factor' in account && account.two_factor === 'on'
    },
    run: ctx => {
      const account = other(ctx)
      if (account)
        ctx.acct.store.getState().openAdmin('users', account.username, 'reset_two_factor')
    },
  },
  {
    id: 'admin_ban_site_wide',
    title: 'Ban site-wide',
    scope: 'admin',
    danger: true,
    targets: ['member', 'message'],
    order: 490,
    available: ctx => banned(ctx) !== null,
    run: ctx => {
      const u = banned(ctx)
      if (u) ctx.acct.store.getState().openDialog({ kind: 'ban_confirm', username: u.username })
    },
  },
  {
    id: 'admin_open_account',
    title: 'Open account',
    scope: 'admin',
    icon: UserRound,
    targets: ['member'],
    order: 480,
    available: ctx => listed(ctx) !== null,
    run: ctx => {
      const u = listed(ctx)
      if (u) ctx.acct.store.getState().openAdmin('users', u.username)
    },
  },
  {
    id: 'admin.user_profile',
    title: 'Access profile and exceptions',
    scope: 'admin',
    icon: UserRound,
    targets: ['member'],
    order: 480.5,
    available: ctx =>
      !!listed(ctx) ||
      (ctx.target.kind === 'member' && ctx.target.where === 'list' && !!banned(ctx)),
    run: ctx => {
      const user = listed(ctx) ?? banned(ctx)
      if (user) ctx.acct.store.getState().openAdmin('users', user.username, 'account_access')
    },
  },
  {
    id: 'admin_new_password',
    secret: true,
    title: 'New temporary password',
    scope: 'admin',
    icon: KeyRound,
    targets: ['member'],
    order: 481,
    available: ctx => other(ctx) !== null,
    run: ctx => {
      const u = other(ctx)
      if (u)
        ctx.acct.store.getState().openDialog({ kind: 'new_password_confirm', username: u.username })
    },
  },
  {
    id: 'admin_sign_out',
    title: 'Sign out everywhere',
    scope: 'admin',
    icon: LogOut,
    targets: ['member'],
    order: 482,
    available: ctx => other(ctx) !== null,
    run: ctx => {
      const u = other(ctx)
      if (u)
        ctx.acct.store.getState().openDialog({ kind: 'sign_out_confirm', username: u.username })
    },
  },
  {
    id: 'admin_add_to_server',
    title: 'Add to server',
    scope: 'admin',
    icon: UserPlus,
    targets: ['member'],
    order: 483,
    available: ctx => listed(ctx) !== null,
    run: ctx => {
      const u = listed(ctx)
      if (u)
        ctx.acct.store.getState().openDialog({ kind: 'admin_add_to_server', username: u.username })
    },
  },
  {
    id: 'admin_delete_account',
    title: 'Delete account',
    scope: 'admin',
    danger: true,
    targets: ['member'],
    order: 491,
    available: ctx => other(ctx) !== null,
    run: ctx => {
      const u = other(ctx)
      if (u)
        ctx.acct.store.getState().openDialog({ kind: 'delete_user_confirm', username: u.username })
    },
  },
  {
    id: 'admin_remove_phrase',
    secret: true,
    title: 'Remove backup phrase',
    scope: 'admin',
    icon: KeyRound,
    danger: true,
    targets: ['member', 'message'],
    order: 489,
    available: ctx => banned(ctx) !== null,
    run: ctx => {
      const u = banned(ctx)
      if (u)
        ctx.acct.store
          .getState()
          .openDialog({ kind: 'remove_phrase_confirm', username: u.username })
    },
  },
]
