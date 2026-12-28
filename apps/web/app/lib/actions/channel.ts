// The menus of a channel, a category and a separator of a server's or a P2P server's channel
// list, and the rows of a server's own menu that add to that list. Marking a channel read and
// muting it are the open place's commands (place.ts).

import { callBlock } from '../policy'
import { openEvents, visibleRoom } from '../place/room_events'
import { CalendarDays, Newspaper, Volume2 } from 'lucide-react'
import { channelChoices, setChannelChoice } from '../channel_feed/choices'
import { eligibleChannel } from '../channel_feed/sources'
import { client } from '../client/client'
import { feedAvailable } from '../feed_navigation'
import { openFeed } from '../profile_posts/open_feed'
import { viewingActions } from './viewing'
import { channelTarget, type ViewingTarget } from '../viewing'
import {
  CATEGORY_STYLES,
  STYLE_NAMES,
  categoryStyleOf,
  subjectNames,
  syncConfirmText,
} from '../categories'
import { copyText } from '../clipboard'
import { canDeleteChannel, NAME_MAX } from '../rules'
import { myPerms } from '../store'
import { Perm, hasPerm, type CategoryStyle } from '../types'
import { signedIn } from './global'
import { notifySettings } from './notify'
import { railServer } from './server'
import { HostedServer, P2pRoom } from '../place/place'
import { channels, type Channels, type ListEntry } from '../place/channels'
import { voice } from '../place/voice'
import { featureAt, isUnsupported } from '../place/feature'
import { subjectName, viewCan } from '../p2p/roles'
import { ownsP2pServer, type ServerView } from '../p2p/server/types'
import type { P2pApp } from '../p2p/app/runtime'
import { P } from '../p2p/state'
import { invitePerms } from '../place/invites'
import { mayCreateInvite } from '../perms'
import { VOICE_CHANNEL_FULL } from '../voice_capacity'
import { systemChannelAction } from './system_channel'
import type { Action, ActionCtx, ArgStep } from './types'
import { labelsOf, markedLabelsOf } from './ctx'
import { unnamed, notAName } from '../names'

// A server or P2P server as its channel list's menus act on it.
interface Room {
  place: HostedServer | P2pRoom
  // Whether you may add, change and remove its channels, categories and separators.
  manages: boolean
  // Its names are your own text.
  own: boolean
  categories: { key: string; name: string }[]
  nameMax: number
  list: Channels | null
  createCategory(name: string): void
  newSeparator(category: string | null): void
}

const listOf = (place: HostedServer | P2pRoom) => {
  const list = featureAt(channels, place)
  return isUnsupported(list) ? null : list
}

const hostedRoom = (ctx: ActionCtx, server: string): Room => {
  const { s, acct } = ctx
  const place = HostedServer.open(acct, server)
  const store = () => acct.store.getState()
  return {
    place,
    manages: signedIn(s) && hasPerm(myPerms(s, server), Perm.ManageChannels),
    own: true,
    categories: (s.servers[server]?.categories ?? []).map(c => ({
      key: String(c.id),
      name: c.name,
    })),
    nameMax: NAME_MAX,
    list: listOf(place),
    createCategory: name => void store().createCategory(server, name),
    newSeparator: category => {
      const id = category === null ? null : Number(category)
      if (id !== null) store().setCategoriesCollapsed(server, [id], false)
      store().openDialog({ kind: 'separator', server, category: id })
    },
  }
}

const peerRoom = (app: P2pApp, v: ServerView): Room => {
  const place = P2pRoom.open(app, v.id)
  return {
    place,
    manages: viewCan(v, P.ManageChannels),
    own: ownsP2pServer(v, app.useP2p.getState().me),
    categories: v.categories.map(c => ({ key: c.id, name: c.name })),
    nameMax: app.p2p.limits().server.nameMax,
    list: listOf(place),
    createCategory: name => void app.p2pServer.createCategory(v.id, name),
    newSeparator: cat => app.p2p.openDialog({ kind: 'separator', room: v.id, cat }),
  }
}

// The server a rail tile, a header or a list row belongs to.
const roomOf = (ctx: ActionCtx): Room | null => {
  const t = ctx.target
  switch (t.kind) {
    case 'server': {
      const server = railServer(ctx)
      return server === null ? null : hostedRoom(ctx, server)
    }
    case 'channel':
    case 'category':
    case 'separator':
      return hostedRoom(ctx, t.server)
    case 'p2p_server':
    case 'p2p_channel':
    case 'p2p_category':
    case 'p2p_separator':
      return ctx.identity ? peerRoom(ctx.identity, t.v) : null
    default:
      return null
  }
}

// The rows of the list a channel or separator is in (`category` null: the one outside any).
const rowsOf = (room: Room, category: string | null): ListEntry[] => {
  const state = room.list?.state.get()
  if (!state) return []
  return category === null
    ? state.loose
    : (state.categories.find(c => c.key === category)?.rows ?? [])
}

const rowKey = (e: ListEntry) =>
  e.kind === 'channel' ? `c${e.channel.key}` : `s${e.separator.key}`

// What a channel's row offers beside what the place's features give.
interface ChannelAt extends Room {
  key: string
  name: string
  kind: 'text' | 'forum' | 'voice'
  category: string | null
  viewing: ViewingTarget | null
  invite: (() => void) | null
  edit(): void
  permissions(): void
  features(): void
  label(sensitive: boolean): void
  // Its text only switch, where the place has one.
  textOnly: { on: boolean; set(on: boolean): void } | null
  sync: ((ctx: ActionCtx) => void) | null
  remove: { body: string; run(): void } | null
}

const hostedChannel = (ctx: ActionCtx, t: Extract<ActionCtx['target'], { kind: 'channel' }>) => {
  const room = hostedRoom(ctx, t.server)
  const { s, acct } = ctx
  const store = () => acct.store.getState()
  const detail = s.servers[t.server]
  const c = detail?.channels.find(x => x.id === t.channel.id) ?? t.channel
  const open = (kind: 'perms' | 'channel_features') =>
    store().openDialog({ kind, server: t.server, channel: c.id })
  const at: ChannelAt = {
    ...room,
    key: String(c.id),
    name: c.name,
    kind: c.kind,
    category: c.category_id === null ? null : String(c.category_id),
    viewing: channelTarget(s.me?.username ?? null, 'instance', t.server, c, acct.conn),
    invite:
      c.kind === 'text' && signedIn(s) && mayCreateInvite(invitePerms(s, t.server), 'link')
        ? () => store().openDialog({ kind: 'server_invite', server: t.server, channel: c.id })
        : null,
    edit: () =>
      store().openDialog({ kind: 'server_settings', server: t.server, section: 'channels' }),
    permissions: () => open('perms'),
    features: () => open('channel_features'),
    label: sensitive => void store().setChannelSensitive(t.server, c.id, sensitive),
    textOnly:
      c.kind === 'text'
        ? { on: !!c.text_only, set: on => void store().setChannelTextOnly(t.server, c.id, on) }
        : null,
    sync:
      c.perm_sync !== true && !!detail?.categories?.some(x => x.id === c.category_id)
        ? () => void store().syncChannelPerms(t.server, c.id)
        : null,
    remove:
      detail && canDeleteChannel(detail.channels, c)
        ? {
            body:
              c.kind === 'text'
                ? `Delete #${c.name}? Its messages are deleted for everyone.`
                : `Delete the voice channel ${c.name}?`,
            run: () => void store().deleteChannel(c.id),
          }
        : null,
  }
  return at
}

const peerChannel = (app: P2pApp, t: Extract<ActionCtx['target'], { kind: 'p2p_channel' }>) => {
  const { v, ch } = t
  const room = peerRoom(app, v)
  const at: ChannelAt = {
    ...room,
    key: ch.id,
    name: ch.name,
    kind: ch.kind === 'voice' ? 'voice' : 'text',
    category: ch.cat,
    viewing: app.peerTarget(app.useP2p.getState(), v.id, ch.id) ?? null,
    invite:
      ch.kind !== 'voice' && viewCan(v, P.Invite)
        ? () => app.p2p.openDialog({ kind: 'server_invite', room: v.id, ch: ch.id })
        : null,
    edit: () => app.p2p.openDialog({ kind: 'server_settings', room: v.id, tab: 'channels' }),
    permissions: () => app.p2p.openDialog({ kind: 'perms', room: v.id, ch: ch.id }),
    features: () => app.p2p.openDialog({ kind: 'channel_features', room: v.id, ch: ch.id }),
    label: sensitive => void app.p2pServer.editChannel(v.id, ch.id, { sensitive }),
    textOnly:
      ch.kind === 'text' && v.textOnlyChannels
        ? {
            on: ch.text_only === true,
            set: on => void app.p2pServer.editChannel(v.id, ch.id, { text_only: on }),
          }
        : null,
    sync:
      ch.cat !== null && !ch.sync
        ? async ctx => {
            const cat = v.categories.find(c => c.id === ch.cat)
            if (!cat) return
            const widens = await app.p2pServer.syncWidens(v.id, ch.id)
            if (widens === null) return
            const go = () => void app.p2pServer.syncChannel(v.id, ch.id)
            if (!widens.length) return go()
            ctx.acct.store.getState().askConfirm({
              title: 'Sync Permissions',
              body: syncConfirmText(
                cat.name,
                `#${ch.name}`,
                subjectNames(widens, subj => subjectName(v, subj, labelsOf(ctx), room.own))
              ),
              confirm: 'Sync',
              action: app.inIdentity(go),
            })
          }
        : null,
    remove: {
      body:
        ch.kind === 'voice'
          ? `Delete the voice channel ${ch.name}?`
          : `Delete #${ch.name}? Its messages stay on members' devices but can't be opened.`,
      run: app.inIdentity(() => void app.p2pServer.removeChannel(v.id, ch.id)),
    },
  }
  return at
}

const channelOf = (ctx: ActionCtx): ChannelAt | null => {
  const t = ctx.target
  if (t.kind === 'channel') return hostedChannel(ctx, t)
  if (t.kind === 'p2p_channel' && ctx.identity) return peerChannel(ctx.identity, t)
  return null
}

const managedChannel = (ctx: ActionCtx) => {
  const at = channelOf(ctx)
  return at?.manages ? at : null
}

// A voice channel's row, with the place's voice state of it.
const voiceOf = (ctx: ActionCtx) => {
  const at = channelOf(ctx)
  if (!at || at.kind !== 'voice') return null
  const v = featureAt(voice, at.place)
  if (isUnsupported(v)) return null
  return { at, voice: v, state: v.channel(at.key).get() }
}

interface CategoryAt extends Room {
  key: string
  name: string
  style: CategoryStyle
  rename(name: string): void
  restyle(style: CategoryStyle): void
  permissions(): void
  remove(): void
}

const categoryOf = (ctx: ActionCtx): CategoryAt | null => {
  const t = ctx.target
  if (t.kind === 'category') {
    const room = hostedRoom(ctx, t.server)
    const c = ctx.s.servers[t.server]?.categories?.find(x => x.id === t.category.id) ?? t.category
    const store = () => ctx.acct.store.getState()
    const style = categoryStyleOf(c.style)
    return {
      ...room,
      key: String(c.id),
      name: c.name,
      style,
      rename: name => void store().renameCategory(c.id, name, style),
      restyle: next => void store().renameCategory(c.id, c.name, next),
      permissions: () => store().openDialog({ kind: 'perms', server: t.server, category: c.id }),
      remove: () => void store().deleteCategory(c.id),
    }
  }
  if (t.kind === 'p2p_category' && ctx.identity) {
    const app = ctx.identity
    const { v, cat } = t
    return {
      ...peerRoom(app, v),
      key: cat.id,
      name: cat.name,
      style: cat.style,
      rename: name => void app.p2pServer.editCategory(v.id, cat.id, { name }),
      restyle: style => void app.p2pServer.editCategory(v.id, cat.id, { style }),
      permissions: () => app.p2p.openDialog({ kind: 'perms', room: v.id, cat: cat.id }),
      remove: app.inIdentity(() => void app.p2pServer.deleteCategory(v.id, cat.id)),
    }
  }
  return null
}

const managedCategory = (ctx: ActionCtx) => {
  const at = categoryOf(ctx)
  return at?.manages ? at : null
}

interface SeparatorAt extends Room {
  key: string
  label: string
  category: string | null
  edit(): void
  remove(): void
}

const separatorOf = (ctx: ActionCtx): SeparatorAt | null => {
  const t = ctx.target
  if (t.kind === 'separator') {
    const store = () => ctx.acct.store.getState()
    const { server, separator } = t
    return {
      ...hostedRoom(ctx, server),
      key: String(separator.id),
      label: separator.label,
      category: separator.category_id === null ? null : String(separator.category_id),
      edit: () => store().openDialog({ kind: 'separator', server, id: separator.id }),
      remove: () => void store().deleteSeparator(separator.id),
    }
  }
  if (t.kind === 'p2p_separator' && ctx.identity) {
    const app = ctx.identity
    const { v, sep } = t
    return {
      ...peerRoom(app, v),
      key: sep.id,
      label: sep.label,
      category: sep.cat,
      edit: () => app.p2p.openDialog({ kind: 'separator', room: v.id, id: sep.id }),
      remove: app.inIdentity(() => void app.p2pServer.deleteSeparator(v.id, sep.id)),
    }
  }
  return null
}

const managedSeparator = (ctx: ActionCtx) => {
  const at = separatorOf(ctx)
  return at?.manages ? at : null
}

// The row a separator moves to one step up or down its list, null at the end.
const stepOf = (ctx: ActionCtx, step: -1 | 1) => {
  const at = managedSeparator(ctx)
  if (!at) return null
  const keys = rowsOf(at, at.category).map(rowKey)
  const from = keys.indexOf(`s${at.key}`)
  const to = from + step
  return from < 0 || to < 0 || to >= keys.length ? null : { at, to }
}

const moveStep = (step: -1 | 1) => (ctx: ActionCtx) => {
  const next = stepOf(ctx, step)
  if (next)
    next.at.list?.move({
      kind: 'separator',
      key: next.at.key,
      category: next.at.category,
      index: next.to,
    })
}

// Where a new separator or category goes: the end of the category acted on, else of the
// channels without one.
const newRowAt = (ctx: ActionCtx) => {
  const t = ctx.target
  const room = roomOf(ctx)
  if (!room?.manages) return null
  if (t.kind === 'category' || t.kind === 'p2p_category')
    return { room, category: categoryOf(ctx)?.key ?? null }
  if (t.kind === 'server' || t.kind === 'p2p_server') return { room, category: null }
  return null
}

const nameStep = (prompt: string): ArgStep => ({
  kind: 'text',
  log: 'hide',
  name: 'name',
  prompt,
  check: (text, ctx) => {
    const max = roomOf(ctx)?.nameMax ?? NAME_MAX
    if (!text.trim()) return 'Enter a name'
    return text.trim().length > max ? `Use at most ${max} characters` : null
  },
})

// The categories a channel or separator may move to, the current one checked.
const categoryChoices = (ctx: ActionCtx, at: Room & { category: string | null }) => [
  { value: '', label: unnamed('No category'), radio: true, checked: at.category === null },
  ...at.categories.map(c => ({
    value: c.key,
    label: markedLabelsOf(ctx).covered(c.name, 'Category', at.own),
    name: true,
    radio: true,
    checked: at.category === c.key,
  })),
]

// Moves a channel or separator to the end of another list.
const moveTo = (
  at: Room & { key: string; category: string | null },
  kind: 'channel' | 'separator',
  cat: string | undefined
) => {
  const to = cat ? cat : null
  if (cat === undefined || to === at.category || !at.list) return
  at.list.move({ kind, key: at.key, category: to, index: rowsOf(at, to).length })
}

const onChannel = { scope: 'channel', targets: ['channel', 'p2p_channel'] } as const
const onCategory = { scope: 'channel', targets: ['category', 'p2p_category'] } as const
const onSeparator = { scope: 'channel', targets: ['separator', 'p2p_separator'] } as const
const onServer = { scope: 'server', targets: ['server', 'p2p_server'] } as const

// Separate actions keep a stale “Show” command from removing a choice made elsewhere.
function channelFeedAction(add: boolean): Action {
  const sourceFor = ({ acct, s, target, server, channel, via }: ActionCtx) => {
    const here = target.kind === 'none' && !s.home && (via === 'palette' || via === 'key')
    if (
      (target.kind !== 'channel' && !here) ||
      !server ||
      !channel ||
      s.guest ||
      !feedAvailable(s) ||
      acct !== client.shown() ||
      acct.identities.coversView()
    )
      return null
    const source = { server, channel: channel.id }
    if (!eligibleChannel(acct, source)) return null
    const chosen = channelChoices(acct)
      .get()
      .some(c => c.server === server && c.channel === channel.id)
    return chosen === add ? null : source
  }
  return {
    id: add ? 'channel_show_in_feed' : 'channel_remove_from_feed',
    title: add ? 'Show in Feed' : 'Remove from Feed',
    icon: Newspaper,
    scope: 'channel',
    targets: ['channel'],
    keywords: ['channel messages', 'announcements'],
    order: 490,
    available: ctx => sourceFor(ctx) !== null,
    run: ctx => {
      const source = sourceFor(ctx)
      if (!source) return
      const { acct } = ctx
      const error = setChannelChoice(acct, source, add)
      if (error !== null) return { kind: 'error', text: error }
      return {
        kind: 'ok',
        text: add ? 'Channel added to your Feed.' : 'Channel removed from your Feed.',
        open: add ? { label: 'Open Feed', run: () => openFeed(acct, 'channels') } : undefined,
      }
    },
  }
}

const channelRows: Action[] = [
  channelFeedAction(true),
  channelFeedAction(false),
  {
    ...onChannel,
    id: 'channel_events',
    title: 'Channel events',
    icon: CalendarDays,
    keywords: ['schedule', 'calendar', 'stage', 'meeting'],
    order: 491,
    available: ctx => {
      const row = channelOf(ctx)
      return !!row && !ctx.s.streamer && visibleRoom(row.place, row.key)
    },
    run: ctx => {
      const row = channelOf(ctx)
      if (row && !ctx.s.streamer && visibleRoom(row.place, row.key)) openEvents(row.place, row.key)
    },
  },
  {
    id: 'channel_join_voice',
    unavailable: ({ s, target }) => (target.kind === 'channel' ? callBlock(s) : null),
    title: 'Join Voice',
    icon: Volume2,
    ...onChannel,
    order: 100,
    disabled: ctx => voiceOf(ctx)?.state.capacityBlocked === true,
    subtitle: ctx => (voiceOf(ctx)?.state.capacityBlocked ? VOICE_CHANNEL_FULL : undefined),
    available: ctx => {
      const at = voiceOf(ctx)
      return (
        !!at &&
        !at.state.connected &&
        (at.state.off === null || (ctx.target.kind === 'channel' && !!callBlock(ctx.s)))
      )
    },
    run: ctx => {
      const at = voiceOf(ctx)
      if (at) at.voice.enter(at.at.key)
    },
  },
  {
    id: 'channel_leave_voice',
    title: 'Leave Voice',
    icon: Volume2,
    danger: true,
    ...onChannel,
    order: 100,
    available: ctx => voiceOf(ctx)?.state.connected === true,
    run: ctx => voiceOf(ctx)?.voice.leave(),
  },
  ...viewingActions(
    ctx => channelOf(ctx)?.viewing ?? null,
    ctx => managedChannel(ctx) !== null,
    (ctx, sensitive) => managedChannel(ctx)?.label(sensitive)
  ),
  notifySettings('channel_notify', 'channel', ['channel', 'p2p_channel'], ctx => {
    const t = ctx.target
    if (t.kind === 'channel')
      return t.channel.kind === 'text' || t.channel.kind === 'forum'
        ? { kind: 'channel', id: t.channel.id, server: t.server }
        : null
    if (t.kind === 'p2p_channel' && ctx.identity && t.ch.kind !== 'voice')
      return ctx.identity.channelScope(t.v.id, t.ch.id)
    return null
  }),
  {
    id: 'channel_text_only',
    title: 'Enable text only',
    label: ctx =>
      unnamed(managedChannel(ctx)?.textOnly?.on ? 'Disable text only' : 'Enable text only'),
    ...onChannel,
    order: 890,
    available: ctx => !!managedChannel(ctx)?.textOnly,
    run: ctx => {
      const t = managedChannel(ctx)?.textOnly
      if (t) t.set(!t.on)
    },
  },
  systemChannelAction('channel_system_here', 'channel', onChannel.targets, 895, ctx => {
    const at = channelOf(ctx)
    return at && { place: at.place, channel: at.key, text: at.kind === 'text' }
  }),
  {
    id: 'channel_invite',
    secret: true,
    title: 'Invite to Channel',
    ...onChannel,
    order: 205,
    available: ctx => !!channelOf(ctx)?.invite,
    run: ctx => channelOf(ctx)?.invite?.(),
  },
  {
    id: 'channel_copy_id',
    title: 'Copy Channel ID',
    ...onChannel,
    order: 900,
    available: ctx => channelOf(ctx) !== null,
    run: ctx => {
      const at = channelOf(ctx)
      if (at) void copyText(at.key)
    },
  },
  {
    id: 'channel_rename',
    title: 'Rename Channel',
    ...onChannel,
    order: 910,
    available: ctx => !!managedChannel(ctx)?.list,
    run: ctx => {
      const at = managedChannel(ctx)
      at?.list?.startRename(at.key)
    },
  },
  {
    id: 'channel_edit',
    title: 'Edit Channel',
    ...onChannel,
    order: 911,
    available: ctx => managedChannel(ctx) !== null,
    run: ctx => managedChannel(ctx)?.edit(),
  },
  {
    id: 'channel_permissions',
    title: 'Permissions',
    ...onChannel,
    order: 912,
    available: ctx => managedChannel(ctx) !== null,
    run: ctx => managedChannel(ctx)?.permissions(),
  },
  {
    id: 'channel_features',
    title: 'Channel features',
    ...onChannel,
    order: 913,
    available: ctx => managedChannel(ctx) !== null,
    run: ctx => managedChannel(ctx)?.features(),
  },
  {
    id: 'channel_move_category',
    title: 'Move to Category',
    ...onChannel,
    order: 914,
    args: [
      {
        kind: 'choice',
        name: 'cat',
        prompt: 'Category',
        choices: ctx => {
          const at = managedChannel(ctx)
          return at ? categoryChoices(ctx, at) : []
        },
      },
    ],
    available: ctx => {
      const at = managedChannel(ctx)
      return !!at?.list && at.categories.length > 0
    },
    run: (ctx, { cat }) => {
      const at = managedChannel(ctx)
      if (at) moveTo(at, 'channel', cat)
    },
  },
  {
    id: 'channel_perm_sync',
    title: 'Sync Permissions',
    subtitle: () => 'With its category',
    ...onChannel,
    order: 915,
    available: ctx => !!managedChannel(ctx)?.sync,
    run: ctx => managedChannel(ctx)?.sync?.(ctx),
  },
  {
    id: 'channel_delete',
    title: 'Delete Channel',
    ...onChannel,
    order: 920,
    danger: true,
    args: [
      {
        kind: 'confirm',
        title: 'Delete Channel',
        body: ctx => managedChannel(ctx)?.remove?.body ?? '',
        confirm: 'Delete',
      },
    ],
    available: ctx => !!managedChannel(ctx)?.remove,
    run: ctx => managedChannel(ctx)?.remove?.run(),
  },
]

const categoryRows: Action[] = [
  {
    id: 'server_create_category',
    title: 'Create Category',
    ...onServer,
    order: 200,
    args: [nameStep('Category name')],
    available: ctx => newRowAt(ctx)?.category === null,
    run: (ctx, { name }) => {
      const at = newRowAt(ctx)
      if (at && name?.trim()) at.room.createCategory(name.trim())
    },
  },
  {
    id: 'category_create_channel',
    title: 'Create Channel',
    ...onCategory,
    order: 100,
    available: ctx => !!managedCategory(ctx)?.list,
    run: ctx => {
      const at = managedCategory(ctx)
      at?.list?.startCreate(at.key)
    },
  },
  {
    id: 'category_rename',
    title: 'Rename Category',
    ...onCategory,
    order: 110,
    args: [nameStep('Category name')],
    available: ctx => managedCategory(ctx) !== null,
    run: (ctx, { name }) => {
      const at = managedCategory(ctx)
      if (at && name?.trim()) at.rename(name.trim())
    },
  },
  {
    id: 'category_style',
    title: 'Category Style',
    ...onCategory,
    order: 112,
    args: [
      {
        kind: 'choice',
        name: 'style',
        prompt: 'Style',
        choices: ctx =>
          CATEGORY_STYLES.map(value => ({
            value,
            label: notAName(STYLE_NAMES[value]),
            radio: true,
            checked: categoryOf(ctx)?.style === value,
          })),
      },
    ],
    available: ctx => managedCategory(ctx) !== null,
    run: (ctx, { style }) => {
      const at = managedCategory(ctx)
      if (at && style !== undefined) at.restyle(categoryStyleOf(style))
    },
  },
  {
    id: 'category_permissions',
    title: 'Permissions',
    ...onCategory,
    order: 115,
    available: ctx => managedCategory(ctx) !== null,
    run: ctx => managedCategory(ctx)?.permissions(),
  },
  {
    id: 'category_delete',
    title: 'Delete Category',
    ...onCategory,
    order: 120,
    danger: true,
    args: [
      {
        kind: 'confirm',
        title: 'Delete Category',
        body: ctx =>
          `Delete the category ${categoryOf(ctx)?.name ?? ''}? Its channels are kept and move out of it.`,
        confirm: 'Delete',
      },
    ],
    available: ctx => managedCategory(ctx) !== null,
    run: ctx => managedCategory(ctx)?.remove(),
  },
  ...(['collapse', 'expand'] as const).map((way): Action => ({
    id: `category_${way}_all`,
    title: way === 'collapse' ? 'Collapse all' : 'Expand all',
    ...onCategory,
    order: way === 'collapse' ? 300 : 310,
    available: ctx => !!categoryOf(ctx)?.list,
    run: ctx => {
      const list = categoryOf(ctx)?.list
      for (const c of list?.state.get().categories ?? []) list?.setOpen(c.key, way === 'expand')
    },
  })),
  {
    id: 'category_copy_id',
    title: 'Copy Category ID',
    ...onCategory,
    order: 900,
    available: ctx => categoryOf(ctx) !== null,
    run: ctx => {
      const at = categoryOf(ctx)
      if (at) void copyText(at.key)
    },
  },
]

const separatorRows: Action[] = [
  {
    id: 'channel_separator_create',
    title: 'Create Separator',
    scope: 'channel',
    targets: [...onServer.targets, ...onCategory.targets],
    orderFor: ctx => (ctx.target.kind.endsWith('category') ? 105 : 210),
    available: ctx => newRowAt(ctx) !== null,
    run: ctx => {
      const at = newRowAt(ctx)
      if (at) at.room.newSeparator(at.category)
    },
  },
  {
    id: 'channel_separator_edit',
    title: 'Edit Separator',
    ...onSeparator,
    order: 100,
    available: ctx => managedSeparator(ctx) !== null,
    run: ctx => managedSeparator(ctx)?.edit(),
  },
  {
    id: 'channel_separator_move_up',
    title: 'Move Up',
    ...onSeparator,
    order: 110,
    available: ctx => stepOf(ctx, -1) !== null,
    run: moveStep(-1),
  },
  {
    id: 'channel_separator_move_down',
    title: 'Move Down',
    ...onSeparator,
    order: 111,
    available: ctx => stepOf(ctx, 1) !== null,
    run: moveStep(1),
  },
  {
    id: 'channel_separator_move_category',
    title: 'Move to Category',
    ...onSeparator,
    order: 112,
    args: [
      {
        kind: 'choice',
        name: 'cat',
        prompt: 'Category',
        choices: ctx => {
          const at = managedSeparator(ctx)
          return at ? categoryChoices(ctx, at) : []
        },
      },
    ],
    available: ctx => {
      const at = managedSeparator(ctx)
      return !!at?.list && at.categories.length > 0
    },
    run: (ctx, { cat }) => {
      const at = managedSeparator(ctx)
      if (at) moveTo(at, 'separator', cat)
    },
  },
  {
    id: 'channel_separator_delete',
    title: 'Delete Separator',
    ...onSeparator,
    order: 120,
    danger: true,
    args: [
      {
        kind: 'confirm',
        title: 'Delete Separator',
        body: ctx => {
          const label = separatorOf(ctx)?.label
          return label
            ? `Delete the separator ${label}? The channels around it stay.`
            : 'Delete this separator? The channels around it stay.'
        },
        confirm: 'Delete',
      },
    ],
    available: ctx => managedSeparator(ctx) !== null,
    run: ctx => managedSeparator(ctx)?.remove(),
  },
]

export const channelActions: Action[] = [...channelRows, ...categoryRows, ...separatorRows]
