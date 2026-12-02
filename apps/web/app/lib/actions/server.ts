// The menus of a server icon on the rail, of the previewed server's icon and of a rail folder.
// Marking read, muting and leaving a server are the server's palette commands (place.ts).

import { ask, sendTo } from '../asks'
import { Bell, BellOff, CheckCheck, Flag, Inbox, UserPlus } from 'lucide-react'
import { inviteUrl, shareLink } from '../invite'
import { isBuiltin } from '../admin_servers'
import { muteEnd, mutedText } from '../notify'
import { copyText } from '../clipboard'
import { myPerms, previewServer, serverNames, serversMarkTargets } from '../store'
import type { RChatState } from '../store_types'
import { Perm, hasPerm } from '../types'
import { signedIn } from './global'
import { mayCreateInvite } from '../perms'
import { invitePerms } from '../place/invites'
import { openReport, openReports } from '../place/moderation'
import { HostedServer } from '../place/place'
import { pauseActions } from './invite_pause'
import { muteStep, muteUntil, notifySettings } from './notify'
import { statusAction } from './status'
import type { Action, ActionCtx } from './types'
import { time } from '../platform/time'

const COPIED = 'Invite link copied'

// The rail icon of a server you are in (or keep as a guest).
export const railServer = ({ s, target }: ActionCtx): string | null =>
  target.kind === 'server' && serverNames(s).includes(target.server) ? target.server : null

// The icon of the server open without joining.
const previewed = ({ s, target }: ActionCtx): string | null =>
  target.kind === 'server' && previewServer(s) === target.server ? target.server : null

// A folder of the instance servers' rail.
const folderOf = ({ target }: ActionCtx) =>
  target.kind === 'folder' && !target.p2p ? target.folder : null

// The folder's servers, each with its own mute end (null: not muted).
const folderMutes = (s: RChatState, servers: string[]) => {
  const now = time().now()
  return servers.map(name => muteEnd(s.notifyPrefs, { kind: 'server', name }, now))
}

const allMuted = (ctx: ActionCtx) => {
  const servers = folderOf(ctx)?.servers ?? []
  return servers.length > 0 && folderMutes(ctx.s, servers).every(e => e !== null)
}

const onServer = { scope: 'server', targets: ['server'] } as const
const onFolder = { scope: 'server', targets: ['folder'] } as const

export const serverActions: Action[] = [
  ...pauseActions('server', 'server', ['server'], ctx => {
    const server = railServer(ctx)
    return server ? HostedServer.open(ctx.acct, server) : null
  }),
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
  notifySettings('server_notify', 'server', ['server'], ctx => {
    const server = railServer(ctx)
    return server === null ? null : { kind: 'server', name: server }
  }),
  statusAction('server_status', 'server', ['server'], ctx => {
    const server = railServer(ctx)
    return server ? HostedServer.open(ctx.acct, server) : null
  }),
  {
    id: 'server_create_category',
    title: 'Create category',
    ...onServer,
    order: 200,
    available: ctx => {
      const server = railServer(ctx)
      return (
        server !== null && signedIn(ctx.s) && hasPerm(myPerms(ctx.s, server), Perm.ManageChannels)
      )
    },
    run: ctx => {
      const server = railServer(ctx)
      if (server) ctx.acct.store.getState().openDialog({ kind: 'category', server })
    },
  },
  {
    id: 'server_create_invite',
    title: 'Invite People',
    icon: UserPlus,
    ...onServer,
    order: 205,
    available: ctx => {
      const server = railServer(ctx)
      if (server === null || !signedIn(ctx.s)) return false
      const detail = ctx.s.servers[server]
      return !!detail && mayCreateInvite(invitePerms(ctx.s, server), 'link')
    },
    run: ctx => {
      const server = railServer(ctx)
      if (server) ctx.acct.store.getState().openDialog({ kind: 'server_invite', server })
    },
  },
  {
    id: 'server_copy_invite',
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
      void sendTo(ctx.acct, ask.standingInvite(server)).then(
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
    id: 'reports_open',
    title: 'Reports',
    icon: Inbox,
    ...onServer,
    order: 215,
    available: ctx => {
      const server = railServer(ctx)
      return (
        server !== null &&
        signedIn(ctx.s) &&
        ctx.s.settings.server_reports &&
        hasPerm(myPerms(ctx.s, server), Perm.ManageReports)
      )
    },
    run: ctx => {
      const server = railServer(ctx)
      if (server) openReports(HostedServer.open(ctx.acct, server))
    },
  },
  {
    id: 'server_report',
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
        ctx.s.settings.instance_reports &&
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
    ...onServer,
    order: 910,
    available: ctx => railServer(ctx) !== null,
    run: ctx => {
      const server = railServer(ctx)
      if (server) void copyText(server)
    },
  },
  {
    id: 'server_remove_from_folder',
    title: 'Remove from folder',
    ...onServer,
    order: 920,
    available: ctx =>
      railServer(ctx) !== null && ctx.target.kind === 'server' && ctx.target.folder !== null,
    run: ctx => {
      const server = railServer(ctx)
      if (server && ctx.target.kind === 'server')
        ctx.acct.store.getState().moveServer(server, ctx.target.at + 1)
    },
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
  {
    id: 'folder_mark_read',
    title: 'Mark as read',
    icon: CheckCheck,
    ...onFolder,
    order: 110,
    available: ctx => !!ctx.s.me && !!folderOf(ctx)?.servers.length,
    disabled: ctx => !serversMarkTargets(ctx.s, folderOf(ctx)?.servers ?? []).length,
    run: ctx => {
      const folder = folderOf(ctx)
      if (folder) void ctx.acct.store.getState().markServersRead(folder.servers)
    },
  },
  {
    id: 'folder_mute',
    title: 'Mute folder',
    icon: BellOff,
    ...onFolder,
    order: 120,
    args: [muteStep],
    available: ctx => !!folderOf(ctx)?.servers.length && !allMuted(ctx),
    run: (ctx, { value }) => {
      const folder = folderOf(ctx)
      if (folder) ctx.acct.store.getState().muteServers(folder.servers, muteUntil(value))
    },
  },
  {
    id: 'folder_unmute',
    title: 'Unmute folder',
    icon: Bell,
    ...onFolder,
    order: 120,
    subtitle: ctx => {
      const ends = folderMutes(ctx.s, folderOf(ctx)?.servers ?? [])
      const [first] = ends
      return first != null && ends.every(e => e === first)
        ? mutedText(first, time().now())
        : undefined
    },
    available: allMuted,
    run: ctx => {
      const folder = folderOf(ctx)
      if (folder) ctx.acct.store.getState().muteServers(folder.servers, null)
    },
  },
  {
    id: 'folder_rename',
    title: 'Edit folder',
    ...onFolder,
    order: 300,
    available: ctx => folderOf(ctx) !== null,
    run: ctx => {
      const folder = folderOf(ctx)
      if (folder) ctx.acct.store.getState().openDialog({ kind: 'rename_folder', id: folder.id })
    },
  },
  {
    id: 'folder_ungroup',
    title: 'Ungroup',
    ...onFolder,
    order: 310,
    available: ctx => folderOf(ctx) !== null,
    run: ctx => {
      const folder = folderOf(ctx)
      if (folder) ctx.acct.store.getState().ungroupFolder(folder.id)
    },
  },
]
