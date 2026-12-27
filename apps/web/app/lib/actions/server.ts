// The menus of a server icon on the rail and of the previewed server's icon.
// Marking read, muting and leaving a server are the server's palette commands (place.ts).

import { reportBlock } from '../policy'
import { ask, sendTo } from '../asks'
import { CalendarDays, Flag, Inbox, UserPlus } from 'lucide-react'
import { inviteUrl, shareLink } from '../invite'
import { isBuiltin } from '../admin_servers'
import { copyText } from '../clipboard'
import { myPerms, previewServer, serverNames } from '../store'
import { Perm, hasPerm } from '../types'
import { signedIn } from './global'
import { mayCreateInvite } from '../perms'
import { invitePerms } from '../place/invites'
import { openReport, openReports } from '../place/moderation'
import { HostedServer, P2pRoom } from '../place/place'
import type { NotifyScope } from '../notify'
import { reportManagerBits } from '../p2p/acl/rules'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { pauseActions } from './invite_pause'
import { notifySettings } from './notify'
import { statusAction } from './status'
import type { Action, ActionCtx } from './types'
import { ops } from '../api/gen'

const COPIED = 'Invite link copied'

// The rail icon of a server you are in (or keep as a guest).
export const railServer = ({ s, target }: ActionCtx): string | null =>
  target.kind === 'server' && serverNames(s).includes(target.server) ? target.server : null

// The icon of the server open without joining.
const previewed = ({ s, target }: ActionCtx): string | null =>
  target.kind === 'server' && previewServer(s) === target.server ? target.server : null

// The server a rail tile or a server's header names, hosted or P2P, with what its rows do.
export interface Tile {
  place: HostedServer | P2pRoom
  id: string
  scope: NotifyScope
  invite: (() => void) | null
  reports: (() => void) | null
  // Takes the tile out of its folder; null outside one.
  unfold: (() => void) | null
}

export const tileOf = (ctx: ActionCtx): Tile | null => {
  const t = ctx.target
  if (t.kind === 'server') {
    const server = railServer(ctx)
    if (server === null) return null
    const { s, acct } = ctx
    const store = () => acct.store.getState()
    const perms = signedIn(s) ? myPerms(s, server) : 0n
    return {
      place: HostedServer.open(acct, server),
      id: server,
      scope: { kind: 'server', name: server },
      invite:
        signedIn(s) && !!s.servers[server] && mayCreateInvite(invitePerms(s, server), 'link')
          ? () => store().openDialog({ kind: 'server_invite', server })
          : null,
      reports:
        signedIn(s) && s.settings.server_reports && hasPerm(perms, Perm.ManageReports)
          ? () => openReports(HostedServer.open(acct, server))
          : null,
      unfold: t.folder === null ? null : () => store().moveServer(server, t.at + 1),
    }
  }
  if (t.kind === 'p2p_server' && ctx.identity) {
    const app = ctx.identity
    const { v } = t
    const place = P2pRoom.open(app, v.id)
    return {
      place,
      id: v.id,
      scope: app.serverScope(v.id),
      invite: viewCan(v, P.Invite)
        ? () => app.p2p.openDialog({ kind: 'server_invite', room: v.id })
        : null,
      reports: viewCan(v, reportManagerBits(v.rules)) ? () => openReports(place) : null,
      unfold: t.folder === null ? null : () => app.p2pRail.move(v.id, t.at + 1),
    }
  }
  return null
}

const onServer = { scope: 'server', targets: ['server'] } as const
const onTile = { scope: 'server', targets: ['server', 'p2p_server'] } as const

export const serverActions: Action[] = [
  ...pauseActions('server', 'server', onTile.targets, ctx => tileOf(ctx)?.place ?? null),
  {
    id: 'apps.workspace',
    title: 'Workspace apps',
    keywords: ['forms', 'sheets', 'documents', 'board'],
    ...onServer,
    available: ({ s, server }) =>
      s.settings.workspace_apps === true &&
      !!s.me &&
      !s.guest &&
      s.view?.kind === 'channel' &&
      s.view.server === server &&
      s.me.servers.some(x => x.name === server),
    run: ({ s, server }) => {
      if (server) s.openDialog({ kind: 'app_preview', server, workspace: true })
    },
  },
  {
    id: 'apps.preview',
    title: 'App previews',
    ...onServer,
    available: ({ s, server }) =>
      !!s.me &&
      !s.guest &&
      s.view?.kind === 'channel' &&
      s.view.server === server &&
      s.me.servers.some(x => x.name === server),
    run: ({ s, server }) => {
      if (server) s.openDialog({ kind: 'app_preview', server })
    },
  },
  notifySettings('server_notify', 'server', onTile.targets, ctx => tileOf(ctx)?.scope ?? null),
  statusAction('server_status', 'server', onTile.targets, ctx => tileOf(ctx)?.place ?? null),
  {
    id: 'server_create_invite',
    secret: true,
    title: 'Invite People',
    icon: UserPlus,
    ...onTile,
    order: 205,
    available: ctx => !!tileOf(ctx)?.invite,
    run: ctx => tileOf(ctx)?.invite?.(),
  },
  {
    id: 'server_copy_invite',
    secret: true,
    title: 'Copy Invite Link',
    ...onServer,
    order: 900,
    available: ctx => {
      const server = railServer(ctx)
      return (
        server !== null &&
        !isBuiltin(server, ctx.s.settings) &&
        ctx.s.servers[server]?.join_mode !== 'closed'
      )
    },
    run: ctx => {
      const server = railServer(ctx)
      if (!server) return
      const mode = ctx.acct.store.getState().servers[server]?.join_mode
      const copied = (url: string) => void copyText(url, COPIED, ctx.acct)
      if (!ctx.s.me && mode === 'name') return copied(inviteUrl(server, null, ctx.acct.shareOrigin))
      void sendTo(ctx.acct, ask.call(ops.get_standing_invite, { path: { name: server } })).then(
        ctx.acct.lifetime.inSession(link => {
          const url = shareLink(server, mode, link, ctx.acct.shareOrigin)
          if (url) copied(url)
          else
            ctx.acct.store
              .getState()
              .setError('This server has no invite link. Its managers can make one.')
        }),
        ctx.acct.lifetime.inSession(() =>
          ctx.acct.store.getState().setError("Couldn't get the invite link. Try again.")
        )
      )
    },
  },
  {
    id: 'server_events',
    title: 'Events',
    icon: CalendarDays,
    ...onTile,
    order: 210,
    available: ctx => {
      const place = tileOf(ctx)?.place
      return place?.kind === 'p2pRoom'
        ? place.app.useP2p.getState().servers[place.room]?.me === 'join'
        : !!place && !!ctx.s.me && !!ctx.s.settings.room_events
    },
    run: ctx => {
      const place = tileOf(ctx)?.place
      if (place) ctx.acct.store.getState().openDialog({ kind: 'room_events', place })
    },
  },
  {
    id: 'reports_open',
    title: 'Reports',
    icon: Inbox,
    ...onTile,
    order: 215,
    available: ctx => !!tileOf(ctx)?.reports,
    run: ctx => tileOf(ctx)?.reports?.(),
  },
  {
    id: 'server_report',
    unavailable: ({ s }) => reportBlock(s, 'instance_reports'),
    title: 'Report Server',
    icon: Flag,
    ...onServer,
    order: 890,
    available: ctx => {
      const server = railServer(ctx)
      return (
        server !== null &&
        signedIn(ctx.s) &&
        !ctx.s.guest &&
        (ctx.s.settings.instance_reports || !!reportBlock(ctx.s, 'instance_reports')) &&
        ctx.s.servers[server]?.creator !== ctx.s.me?.username
      )
    },
    run: ctx => {
      const server = railServer(ctx)
      if (server) openReport(HostedServer.open(ctx.acct, server), { kind: 'server' })
    },
  },
  {
    id: 'server_copy_id',
    title: 'Copy Server ID',
    ...onTile,
    order: 910,
    available: ctx => tileOf(ctx) !== null,
    run: ctx => {
      const tile = tileOf(ctx)
      if (tile) void copyText(tile.id)
    },
  },
  {
    id: 'server_remove_from_folder',
    title: 'Remove from folder',
    ...onTile,
    order: 920,
    available: ctx => !!tileOf(ctx)?.unfold,
    run: ctx => tileOf(ctx)?.unfold?.(),
  },
  {
    id: 'guest_server_join',
    title: 'Join Server',
    ...onServer,
    order: 100,
    available: ctx => previewed(ctx) !== null,
    run: ctx => {
      const server = previewed(ctx)
      if (server) void ctx.acct.store.getState().joinPreview(server)
    },
  },
  {
    id: 'guest_server_copy_id',
    title: 'Copy Server ID',
    ...onServer,
    order: 910,
    available: ctx => previewed(ctx) !== null,
    run: ctx => {
      const server = previewed(ctx)
      if (server) void copyText(server)
    },
  },
]
