// What can be done with a folder of the servers' rail or of the P2P servers' rail. The folder's
// menu reads this list.

import { Bell, BellOff, CheckCheck, Palette } from 'lucide-react'
import { FOLDER_PRESETS } from '../folder_colors'
import type { Folder } from '../nav_layout'
import { muteEnd, mutedText, type NotifyScope } from '../notify'
import { serverPings, serverUnread } from '../p2p/alerts'
import { serverScope } from '../p2p/app'
import { time } from '../platform/time'
import { serversMarkTargets } from '../store'
import { muteStep, muteUntil } from './notify'

import type { Action, ActionCtx, ArgChoice } from './types'
import { identityActions } from './identity'
import { unnamed, notAName } from '../names'
export const peerFolder = identityActions(identity => {
  const CUSTOM = 'custom'
  const DEFAULT = 'default'

  // The target folder as its rail has it now, with what its rows do there.
  interface FolderNow {
    folder: Folder
    p2p: boolean
    // Its servers' notification scopes.
    scopes: NotifyScope[]
    unread: boolean
    markRead(): void
    edit(focus?: 'color'): void
    ungroup(): void
    setColor(color: string | null): void
  }

  const hostedNow = ({ s, acct }: ActionCtx, folder: Folder): FolderNow => {
    const store = () => acct.store.getState()
    return {
      folder,
      p2p: false,
      scopes: folder.servers.map(name => ({ kind: 'server', name })),
      unread: serversMarkTargets(s, folder.servers).length > 0,
      markRead: () => void store().markServersRead(folder.servers),
      edit: focus =>
        store().openDialog({ kind: 'rename_folder', id: folder.id, ...(focus ? { focus } : {}) }),
      ungroup: () => store().ungroupFolder(folder.id),
      setColor: color => store().setFolderColor(folder.id, color),
    }
  }

  const peerNow = ({ s }: ActionCtx, folder: Folder): FolderNow => {
    const app = identity()
    const views = folder.servers.flatMap(id => app.useP2p.getState().servers[id] ?? [])
    return {
      folder,
      p2p: true,
      scopes: folder.servers.map(serverScope),
      unread: views.some(v => serverUnread(v, s.notifyPrefs) || serverPings(v, s.notifyPrefs) > 0),
      markRead: () => {
        for (const v of views) if (v.me === 'join') void app.p2pServer.markAllRead(v.id)
      },
      edit: focus =>
        app.p2p.openDialog({ kind: 'p2p_folder', id: folder.id, ...(focus ? { focus } : {}) }),
      ungroup: () => app.p2pRail.ungroup(folder.id),
      setColor: color => app.p2pRail.setFolderColor(folder.id, color),
    }
  }

  const folderNow = (ctx: ActionCtx): FolderNow | null => {
    const { identity: selected, s, target } = ctx
    if (target.kind !== 'folder') return null
    const inP2p = target.p2p === true
    if (inP2p && !selected) return null
    const entries = inP2p ? identity().useP2p.getState().layout.servers : s.layout.servers
    const folder = entries.find(
      (e): e is Folder => typeof e !== 'string' && e.id === target.folder.id
    )
    if (!folder) return null
    return inP2p ? peerNow(ctx, folder) : hostedNow(ctx, folder)
  }

  // Each server's own mute end (null: not muted).
  const mutes = (ctx: ActionCtx) => {
    const now = time().now()
    return (folderNow(ctx)?.scopes ?? []).map(scope => muteEnd(ctx.s.notifyPrefs, scope, now))
  }

  const allMuted = (ctx: ActionCtx) => {
    const ends = mutes(ctx)
    return ends.length > 0 && ends.every(e => e !== null)
  }

  const colorChoices = (ctx: ActionCtx): ArgChoice[] => {
    const color = folderNow(ctx)?.folder.color ?? null
    const preset = FOLDER_PRESETS.some(p => p.color === color)
    const custom = color !== null && !preset
    return [
      ...FOLDER_PRESETS.map(p => ({
        value: p.color,
        label: notAName(p.label),
        swatch: p.color,
        radio: true,
        checked: p.color === color,
      })),
      {
        value: CUSTOM,
        label: unnamed('Custom color'),
        ...(custom ? { swatch: color } : {}),
        radio: true,
        checked: custom,
      },
      { value: DEFAULT, label: unnamed('Default'), radio: true, checked: color === null },
    ]
  }

  const onFolder = { scope: 'server', targets: ['folder'] } as const

  const folderActions: Action[] = [
    {
      id: 'folder_mark_read',
      title: 'Mark as read',
      icon: CheckCheck,
      ...onFolder,
      order: 110,
      available: ctx => !!ctx.s.me && !!folderNow(ctx)?.folder.servers.length,
      disabled: ctx => !folderNow(ctx)?.unread,
      run: ctx => folderNow(ctx)?.markRead(),
    },
    {
      id: 'folder_mute',
      title: 'Mute folder',
      icon: BellOff,
      ...onFolder,
      order: 120,
      args: [muteStep],
      available: ctx => !!folderNow(ctx)?.folder.servers.length && !allMuted(ctx),
      run: (ctx, { value }) => {
        const now = folderNow(ctx)
        if (now) ctx.acct.store.getState().muteScopes(now.scopes, muteUntil(value))
      },
    },
    {
      id: 'folder_unmute',
      title: 'Unmute folder',
      icon: Bell,
      ...onFolder,
      order: 120,
      subtitle: ctx => {
        const ends = mutes(ctx)
        const [first] = ends
        return first != null && ends.every(e => e === first)
          ? mutedText(first, time().now())
          : undefined
      },
      available: allMuted,
      run: ctx => {
        const now = folderNow(ctx)
        if (now) ctx.acct.store.getState().muteScopes(now.scopes, null)
      },
    },
    {
      id: 'folder_color',
      title: 'Folder color',
      ...onFolder,
      order: 200,
      icon: Palette,
      keywords: ['folder', 'color', 'colour'],
      available: ctx => folderNow(ctx) !== null,
      args: [{ kind: 'choice', name: 'color', prompt: 'Folder color', choices: colorChoices }],
      run: (ctx, { color }) => {
        const now = folderNow(ctx)
        if (!now) return
        if (color === CUSTOM) now.edit('color')
        else now.setColor(color === DEFAULT ? null : color)
      },
    },
    {
      id: 'folder_rename',
      title: 'Edit folder',
      ...onFolder,
      order: 300,
      available: ctx => folderNow(ctx) !== null,
      run: ctx => folderNow(ctx)?.edit(),
    },
    {
      id: 'folder_ungroup',
      title: 'Ungroup',
      ...onFolder,
      order: 310,
      available: ctx => folderNow(ctx) !== null,
      run: ctx => folderNow(ctx)?.ungroup(),
    },
  ]

  return { actions: folderActions }
})
export const folderActions = peerFolder.actions
