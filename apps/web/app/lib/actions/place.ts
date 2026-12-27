import { leaveBlock } from '../policy'
import { SNIPPETS_ENABLED } from '../personal/availability'
import { snippetWriter } from '../personal/requests'
import { ask, sendTo } from '../asks'
// Commands on the open place: its conversation (the open thread, else the channel or DM), the
// channel, the DM and the server.

import { hostedSwitches, hostedViewSwitches } from '../place/features'
import { serverBanner } from '../identity/protections'
import { canRemoveRequirement, messageServer } from '../selectors'
import { openTimeout } from '../place/moderation'
import { HostedServer, P2pDm, P2pRoom } from '../place/place'
import { composer, type CreatePollTarget } from '../place/composer'
import { featureAt, isUnsupported } from '../place/feature'
import { canSeeLeaderboard } from '../place/leaderboard'
import { onboardingOf } from '../place/onboarding'
import { hasWelcome } from '../server_onboarding'
import { following, openFollowing } from '../place/following'
import {
  AppWindow,
  BookOpen,
  AtSign,
  BarChart3,
  PanelTop,
  Rss,
  Bell,
  BellOff,
  Check,
  CheckCheck,
  FileClock,
  DoorOpen,
  IdCard,
  Link,
  LogOut,
  MessagesSquare,
  Phone,
  Pin,
  Search,
  Settings,
  ShieldCheck,
  SquareCheck,
  Timer,
  TimerOff,
  Trophy,
  Video,
  Webhook,
  X,
} from 'lucide-react'
import {
  LEVELS,
  muteEnd,
  mutedText,
  ownRule,
  parentScope,
  untilText,
  type Level,
  type NotifyScope,
} from '../notify'
import { openPollFromPalette } from '../palette_store'
import { askEmbed } from '../place/embed_ask'
import { copyPlaceLink, openConversationLink } from './place_links'
import { pollTargetSwitches, type PollTarget } from '../polls_store'
import { dayEndTs } from '../search'
import { Ended } from '../slices/ctx'
import {
  myPerms,
  scopeMarkTargets,
  mayEditProfile,
  serverAdminPerms,
  serverNames,
  serversMarkTargets,
  userRefFor,
} from '../store'
import type { RChatState } from '../store_types'
import { Perm, hasPerm } from '../types'
import { viewKey } from '../view'
import { signedIn, username, usernameStep } from './global'
import { muteStep, muteUntil } from './notify'
import { railServer, tileOf } from './server'
import { dmRoomId } from '../p2p/dm'
import { identityScopeKey } from '../p2p/app/host'
import { chatKey } from '../p2p/app/store'
import { serverPings, serverUnread } from '../p2p/alerts'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { editsRoomProfile } from '../server_profile_editor'
import type { Action, ActionCtx, ArgChoice, ArgStep, Scope, Target } from './types'
import { labelsOf, markedLabelsOf } from './ctx'
import { time } from '../platform/time'
import {
  unnamed,
  labelWith,
  serverName,
  personCalled,
  type Label,
  type Said,
  notAName,
} from '../names'

const ownServerOf = ({ s, server }: ActionCtx) =>
  server !== null &&
  !!s.me &&
  (s.me.servers.find(x => x.name === server)?.creator ?? s.servers[server]?.creator) ===
    s.me.username

// "Call Alice": the DM's other person through the viewer's filter; the row is marked as a name.
const called = <const V extends string>(ctx: ActionCtx, verb: Said<V>): Label =>
  ctx.dm
    ? labelWith`${unnamed(verb)} ${markedLabelsOf(ctx)(personCalled(ctx.dm.other.display_name, ctx.dm.other.username))}`
    : unnamed(verb)

const what = (ctx: ActionCtx): Label => {
  const { channel } = ctx
  if (!channel) return unnamed(ctx.dm ? 'this DM' : 'this conversation')
  const say = labelsOf(ctx)
  return say.line(
    'this channel',
    () => labelWith`#${say.covered(channel.name, 'this channel', ownServerOf(ctx))}`
  )
}

// The open channel or DM, as the view names it (its details may not have loaded yet).
const notifyHere = ({ s }: ActionCtx): NotifyScope | null => {
  const v = s.view
  if (!v) return null
  return v.kind === 'channel'
    ? { kind: 'channel', id: v.channelId, server: v.server }
    : { kind: 'dm', id: v.dmId }
}

// The DM with a mutual P2P contact, for an identity with a key of its own.
export const peerDmScope = ({ target, identity }: ActionCtx): NotifyScope | null => {
  if (target.kind !== 'p2p_contact' || !identity || !target.me) return null
  const c = identity.useP2p.getState().contacts.find(x => x.ik === target.c.ik)
  return c?.state === 'mutual' ? { kind: 'p2p', room: dmRoomId(target.me, c.ik) } : null
}

// A sidebar DM's or a text channel's, else the open channel's or DM's.
const notifyTarget = (ctx: ActionCtx): NotifyScope | null => {
  const t = ctx.target
  switch (t.kind) {
    case 'dm':
      return t.where === 'sidebar' ? { kind: 'dm', id: t.dm.id } : null
    case 'channel':
      return t.channel.kind === 'text'
        ? { kind: 'channel', id: t.channel.id, server: t.server }
        : null
    case 'p2p_channel':
      return ctx.identity && t.ch.kind !== 'voice'
        ? ctx.identity.channelScope(t.v.id, t.ch.id)
        : null
    case 'p2p_contact':
      return peerDmScope(ctx)
    default:
      return notifyHere(ctx)
  }
}

// A rail server icon's or P2P server's, else the open server's.
const notifyServer = (ctx: ActionCtx): NotifyScope | null => {
  if (ctx.target.kind === 'server' || ctx.target.kind === 'p2p_server')
    return tileOf(ctx)?.scope ?? null
  return ctx.server === null ? null : { kind: 'server', name: ctx.server }
}

// A P2P server's tile or header.
const peerTile = ({ target, identity }: ActionCtx) =>
  identity && target.kind === 'p2p_server' ? { app: identity, v: target.v } : null

// The server a tile or header names, else the open one.
const hostedTile = (ctx: ActionCtx) =>
  ctx.target.kind === 'server' ? railServer(ctx) : ctx.target.kind === 'none' ? ctx.server : null

const serverGuide = (ctx: ActionCtx) => {
  const peer = ctx.identity?.useP2p.getState().server
  if (
    ctx.identity &&
    peer &&
    (ctx.target.kind === 'none' ||
      (ctx.target.kind === 'p2p_server' && ctx.target.v.id === peer.room))
  )
    return onboardingOf(P2pRoom.open(ctx.identity, peer.room)).guide
  const server = hostedTile(ctx)
  return server && server === ctx.server
    ? onboardingOf(HostedServer.open(ctx.acct, server)).guide
    : null
}

const standingsPlace = (ctx: ActionCtx) => {
  const peer = peerTile(ctx)
  if (peer) return P2pRoom.open(peer.app, peer.v.id)
  const current = ctx.target.kind === 'none' && ctx.identity?.useP2p.getState().server
  if (current && ctx.identity) return P2pRoom.open(ctx.identity, current.room)
  const server = hostedTile(ctx)
  return server ? HostedServer.open(ctx.acct, server) : null
}

const waitingCount = (ctx: ActionCtx) => {
  const peer = peerTile(ctx)
  if (peer) return peer.v.waitingCount ?? 0
  const server = hostedTile(ctx)
  return server && hasPerm(myPerms(ctx.s, server), Perm.Kick)
    ? (ctx.s.onboardingUpdates[server]?.pending ?? 0)
    : 0
}

// A P2P server published through this site's bridge, for who manages it.
const bridged = (ctx: ActionCtx) => {
  const t = peerTile(ctx)
  const bridge = t?.app.useP2p.getState().bridge
  return t && ctx.target.kind === 'p2p_server' && bridge && t.v.bridgesIn.includes(bridge.ik)
    ? t
    : null
}

const mutedNow = (s: RChatState, scope: NotifyScope) => {
  const until = ownRule(s.notifyPrefs, scope)?.muteUntil
  return until === 'forever' || (typeof until === 'number' && until > time().now())
}

const levelChoices: ArgChoice[] = [
  ...LEVELS.map(l => ({ value: l.level, label: notAName(l.label) })),
  { value: 'default', label: unnamed('Default') },
]

interface NotifyPlace {
  key: string
  scope: Scope
  of(ctx: ActionCtx): NotifyScope | null
  // In titles: a fixed name, or one from the context.
  name: string | ((ctx: ActionCtx) => Label)
  // The menus mute and unmute join, which name the place by its noun ("Mute DM").
  menu?: { targets: readonly Target['kind'][]; noun(ctx: ActionCtx): string }
}

const named = (p: NotifyPlace, verb: string, alone: string) => {
  const name = p.name
  return typeof name === 'string'
    ? { title: `${verb} ${name}` }
    : { title: alone, label: (ctx: ActionCtx) => labelWith`${notAName(verb)} ${name(ctx)}` }
}

// Mute and unmute in the menus `p.menu` names, labelled there by the place's noun.
const inMenus = (p: NotifyPlace, verb: string, alone: string) => {
  const plain = named(p, verb, alone)
  const { menu } = p
  if (!menu) return plain
  const label = (ctx: ActionCtx) =>
    ctx.via === 'menu'
      ? notAName(`${verb} ${menu.noun(ctx)}`)
      : (plain.label?.(ctx) ?? notAName(plain.title))
  return { ...plain, label, targets: menu.targets, order: 120 }
}

const notifyActions = (p: NotifyPlace): Action[] => [
  {
    id: `mute_${p.key}`,
    ...inMenus(p, 'Mute', 'Mute'),
    scope: p.scope,
    icon: BellOff,
    keywords: ['notifications', 'silence'],
    subtitle: ctx => {
      const scope = p.menu && ctx.via === 'menu' ? p.of(ctx) : null
      const parent = scope && parentScope(scope)
      const now = time().now()
      const end = parent && muteEnd(ctx.s.notifyPrefs, parent, now)
      return end ? `Server muted ${untilText(end, now)}` : undefined
    },
    args: [muteStep],
    available: ctx => {
      const scope = p.of(ctx)
      return scope !== null && !mutedNow(ctx.s, scope)
    },
    run: (ctx, { value }) => {
      const scope = p.of(ctx)
      if (scope) ctx.acct.store.getState().muteScope(scope, muteUntil(value))
    },
  },
  {
    id: `unmute_${p.key}`,
    ...inMenus(p, 'Unmute', 'Unmute'),
    scope: p.scope,
    icon: Bell,
    keywords: ['notifications'],
    subtitle: ctx => {
      const scope = p.menu && ctx.via === 'menu' ? p.of(ctx) : null
      const now = time().now()
      const end = scope && muteEnd(ctx.s.notifyPrefs, scope, now)
      return end ? mutedText(end, now) : undefined
    },
    available: ctx => {
      const scope = p.of(ctx)
      return scope !== null && mutedNow(ctx.s, scope)
    },
    run: ctx => {
      const scope = p.of(ctx)
      if (scope) ctx.acct.store.getState().muteScope(scope, null)
    },
  },
  {
    id: `level_${p.key}`,
    ...named(p, 'Notification level for', 'Notification level'),
    scope: p.scope,
    icon: Bell,
    keywords: ['notify', 'mentions', 'all messages', 'nothing'],
    args: [
      { kind: 'choice', name: 'value', prompt: 'Notify me about', choices: () => levelChoices },
    ],
    available: ctx => p.of(ctx) !== null,
    run: (ctx, { value }) => {
      const scope = p.of(ctx)
      if (scope)
        ctx.acct.store
          .getState()
          .setNotifyLevel(scope, value === 'default' ? null : (value as Level))
    },
  },
]

const dateStep: ArgStep = {
  kind: 'text',
  log: 'keep',
  name: 'value',
  prompt: 'Date, YYYY-MM-DD',
  check: t => (dayEndTs(t.trim()) === null ? 'Use a date like 2025-01-31' : null),
}

const jumpToDate = async ({ acct, s }: ActionCtx, date: string) => {
  const v = s.view
  const end = dayEndTs(date.trim())
  if (v?.kind !== 'channel' || end === null) return
  try {
    const page = await acct.lifetime.live(
      sendTo(acct, ask.search({ server: v.server, channel_id: v.channelId, before_ts: end }))
    )
    const hit = page.items[0]
    if (!hit) {
      acct.store.getState().showToast('No messages on or before that day')
      return
    }
    await acct.store.getState().jumpTo(viewKey(v), hit.message.id, true)
  } catch (e) {
    if (!(e instanceof Ended)) acct.store.getState().setError("Couldn't search this channel")
  }
}

const textChannel = ({ channel }: ActionCtx) => channel?.kind === 'text'

const may =
  (...perms: bigint[]) =>
  ({ s, server }: ActionCtx) =>
    signedIn(s) && server !== null && perms.some(p => hasPerm(myPerms(s, server), p))

const composerTarget = ({ s, server, channel }: ActionCtx): PollTarget | null => {
  if (!signedIn(s)) return null
  if (s.panel?.kind === 'thread') {
    const root = s.panel.root
    const dm = root.dm_id !== null
    const where = dm ? null : (messageServer(s, root) ?? server)
    return hostedSwitches(s, where, root.channel_id).part(dm ? 'dm_threads' : 'threads')
      ? { kind: 'thread', id: root.id }
      : null
  }
  if (s.view?.kind === 'dm') return { kind: 'dm', id: s.view.dmId }
  if (!channel || channel.kind !== 'text' || server === null) return null
  if (s.servers[server]?.read_only?.includes(channel.id)) return null
  return { kind: 'channel', id: channel.id }
}

const pollTarget = (ctx: ActionCtx): CreatePollTarget | null => {
  const app = ctx.identity
  const s = app?.useP2p.getState()
  if (app && s && (s.home || s.server)) {
    if (!app.isCurrent() || !s.chat || (s.server && s.server.ch !== s.chat.ch)) return null
    const list =
      s.thread?.room === s.chat.room && s.thread.ch === (s.chat.ch ?? null) ? 'thread' : 'main'
    const place = s.server
      ? P2pRoom.open(app, s.server.room, list)
      : P2pDm.open(app, s.chat.room, list)
    const c = featureAt(composer, place)
    if (isUnsupported(c)) return null
    const target = c.at(list).state.get().poll
    return isUnsupported(target) ? null : target
  }
  const target = composerTarget(ctx)
  return target && pollTargetSwitches(ctx.s, target).part('polls') ? target : null
}

const inDm = ({ s, dm }: ActionCtx) => signedIn(s) && dm !== null && !dm.is_self

const callable = (ctx: ActionCtx) => {
  const { s, dm } = ctx
  return inDm(ctx) && dm !== null && !Object.hasOwn(s.blocked, dm.other.username) && s.call === null
}

function followPlace(ctx: ActionCtx) {
  const t = ctx.target
  if (t.kind === 'p2p_channel' && ctx.identity)
    return { place: P2pRoom.open(ctx.identity, t.v.id), key: t.ch.id, name: t.ch.name }
  if (t.kind === 'none' && ctx.identity) {
    const peer = ctx.identity.useP2p.getState()
    const room = peer.server
    if (room) {
      const ch = peer.servers[room.room]?.channels.find(c => c.id === room.ch && !c.gone)
      return ch ? { place: P2pRoom.open(ctx.identity, room.room), key: ch.id, name: ch.name } : null
    }
    if (peer.home) return null
  }
  const server = t.kind === 'channel' ? t.server : ctx.server,
    ch = t.kind === 'channel' ? t.channel : ctx.channel
  return server && ch
    ? { place: HostedServer.open(ctx.acct, server), key: String(ch.id), name: ch.name }
    : null
}
// The conversation open in the identity shown, while its P2P view covers the hosted one.
const peerOpen = ({ identity: app }: ActionCtx) => {
  const st = app?.useP2p.getState()
  if (!app || !st || !(st.home || st.server) || !app.isCurrent() || !st.chat) return null
  return { app, st, chat: st.chat }
}

// Opens the webhooks of the place a tile, a header or a text channel's row belongs to, else of
// the open server, for who manages them there.
const hooksAt = (ctx: ActionCtx): (() => void) | null => {
  const t = ctx.target
  if (t.kind === 'p2p_server' || t.kind === 'p2p_channel') {
    const app = ctx.identity
    const { v } = t
    if (!app || !v.hooksManaged || v.readOnly) return null
    if (t.kind === 'p2p_channel' && t.ch.kind === 'voice') return null
    return () => app.p2p.openDialog({ kind: 'server_settings', room: v.id, tab: 'webhooks' })
  }
  if (t.kind === 'channel' && t.channel.kind !== 'text') return null
  const server = t.kind === 'server' ? railServer(ctx) : ctx.server
  if (server === null || !may(Perm.ManageWebhooks, Perm.ManageChannels)({ ...ctx, server }))
    return null
  return () => ctx.acct.store.getState().openDialog({ kind: 'webhooks', server })
}

const insertSnippet: Action = {
  id: 'insert_snippet',
  title: 'Insert snippet',
  scope: 'global',
  icon: MessagesSquare,
  keywords: ['reply', 'saved text'],
  available: ({ acct }) => snippetWriter(acct) !== null,
  run: ({ acct }) => snippetWriter(acct)?.open(),
}

export const placeActions: Action[] = [
  ...(SNIPPETS_ENABLED ? [insertSnippet] : []),
  {
    id: 'channel_follow',
    title: 'Follow channel',
    scope: 'channel',
    icon: Rss,
    targets: ['channel', 'p2p_channel'],
    available: ctx => {
      const at = followPlace(ctx)
      if (!at) return false
      const f = featureAt(following, at.place)
      return !isUnsupported(f) && f.canFollow(at.key)
    },
    run: ctx => {
      const at = followPlace(ctx)
      if (at) openFollowing(at.place, at.key, at.name, 'add')
    },
  },
  {
    id: 'channel_follows',
    title: 'Follows',
    scope: 'channel',
    icon: Rss,
    targets: ['channel', 'p2p_channel'],
    available: ctx => {
      const at = followPlace(ctx)
      if (!at) return false
      const f = featureAt(following, at.place)
      return !isUnsupported(f) && f.canManage(at.key)
    },
    run: ctx => {
      const at = followPlace(ctx)
      if (at) openFollowing(at.place, at.key, at.name, 'subscriptions')
    },
  },

  {
    id: 'mark_read_here',
    title: 'Mark as read',
    label: ctx =>
      ctx.via === 'menu' ? unnamed('Mark as read') : labelWith`Mark ${what(ctx)} as read`,
    scope: 'channel',
    icon: Check,
    iconFor: ({ via }) => (via === 'menu' ? CheckCheck : Check),
    keywords: ['read', 'unread'],
    targets: ['dm', 'channel', 'p2p_channel'],
    order: 110,
    disabled: ({ s, list, target }) => {
      if (target.kind !== 'p2p_channel') return list === null || !scopeMarkTargets(s, list).length
      const c = target.v.chans[target.ch.id]
      return !c || !(c.unread || c.pings)
    },
    available: ({ s, list, target, identity }) =>
      target.kind === 'channel'
        ? target.channel.kind === 'text' && !!s.me?.servers.some(x => x.name === target.server)
        : target.kind === 'p2p_channel'
          ? !!identity && target.ch.kind !== 'voice'
          : list !== null,
    run: ({ acct, list, target, identity }) => {
      if (target.kind === 'p2p_channel')
        void identity?.p2pServer.markRead(target.v.id, target.ch.id)
      else if (list) void acct.store.getState().markScopesRead([list])
    },
  },
  {
    id: 'jump_unread',
    title: 'Jump to first unread',
    scope: 'channel',
    icon: AtSign,
    available: ({ list }) => list !== null,
    run: ({ acct }) => void acct.store.getState().jumpToUnread(),
  },
  {
    id: 'jump_present',
    title: 'Jump to present',
    scope: 'channel',
    icon: CheckCheck,
    keywords: ['latest', 'bottom'],
    available: ({ list }) => list !== null,
    run: ({ acct, list }) => {
      if (list) void acct.store.getState().jumpToPresent(list)
    },
  },
  {
    id: 'select',
    title: 'Select messages',
    scope: 'channel',
    icon: SquareCheck,
    keywords: ['bulk', 'delete', 'export'],
    available: ctx =>
      ctx.s.selection === null && (peerOpen(ctx) ? !ctx.s.guest : ctx.list !== null),
    run: ctx => {
      const peer = peerOpen(ctx)
      const list = peer ? identityScopeKey(peer.app.localId, `p2p:${chatKey(peer.chat)}`) : ctx.list
      if (list) ctx.acct.store.getState().startSelection(list)
    },
  },
  {
    id: 'pins',
    title: 'Show pinned messages',
    scope: 'channel',
    icon: Pin,
    available: ctx => peerOpen(ctx) !== null || ctx.list !== null,
    run: ctx => {
      const peer = peerOpen(ctx)
      if (peer) void peer.app.p2pDm.openPins()
      else ctx.acct.store.getState().openPins()
    },
  },
  {
    id: 'open_threads',
    title: 'Show threads',
    scope: 'channel',
    icon: MessagesSquare,
    keywords: ['thread', 'replies'],
    available: ctx => {
      const peer = peerOpen(ctx)
      if (peer) return peer.st.server !== null ? !!peer.chat.ch : peer.st.home
      return ctx.list !== null && ctx.channel?.kind !== 'voice'
    },
    run: ctx => {
      const peer = peerOpen(ctx)
      if (peer) peer.app.p2pDm.openThreads()
      else ctx.acct.store.getState().openThreads()
    },
  },
  {
    id: 'copy_link_here',
    title: 'Copy link',
    label: ctx => {
      const place = openConversationLink(ctx)
      return unnamed(
        place?.kind === 'dm' || (place?.kind === 'peer' && !place.ch)
          ? 'Copy DM Link'
          : 'Copy Channel Link'
      )
    },
    scope: 'channel',
    icon: Link,
    keywords: ['share', 'url'],
    available: ctx => openConversationLink(ctx) !== null,
    run: ctx => {
      const place = openConversationLink(ctx)
      if (place) void copyPlaceLink(ctx, place)
    },
  },
  {
    id: 'search_channel',
    title: 'Search messages on the server',
    scope: 'channel',
    icon: Search,
    available: ctx => textChannel(ctx) && hostedViewSwitches(ctx.s).part('message_search') !== null,
    run: ({ acct }) => acct.store.getState().openSearch(),
  },
  {
    id: 'jump_date',
    title: 'Jump to date',
    scope: 'channel',
    icon: FileClock,
    keywords: ['history', 'day'],
    args: [dateStep],
    available: textChannel,
    run: (ctx, { value }) => void jumpToDate(ctx, value),
  },
  ...notifyActions({
    key: 'here',
    scope: 'channel',
    of: notifyTarget,
    name: what,
    menu: {
      targets: ['dm', 'channel', 'p2p_channel', 'p2p_contact'],
      noun: ({ target }) =>
        target.kind === 'dm' || target.kind === 'p2p_contact' ? 'DM' : 'Channel',
    },
  }),
  {
    id: 'mark_server_read',
    title: 'Mark this server as read',
    label: ({ via }) => unnamed(via === 'menu' ? 'Mark as read' : 'Mark this server as read'),
    scope: 'server',
    icon: Check,
    iconFor: ({ via }) => (via === 'menu' ? CheckCheck : Check),
    targets: ['server', 'p2p_server'],
    order: 110,
    disabled: ({ s, server, target }) => {
      if (target.kind !== 'p2p_server')
        return server === null || !serversMarkTargets(s, [server]).length
      return !(serverUnread(target.v, s.notifyPrefs) || serverPings(target.v, s.notifyPrefs) > 0)
    },
    available: ctx =>
      ctx.target.kind === 'server'
        ? !!ctx.s.me && railServer(ctx) !== null
        : ctx.target.kind === 'p2p_server'
          ? !!ctx.identity
          : ctx.server !== null,
    run: ({ acct, server, target, identity }) => {
      if (target.kind === 'p2p_server') void identity?.p2pServer.markAllRead(target.v.id)
      else if (server) void acct.store.getState().markServerRead(server)
    },
  },
  ...notifyActions({
    key: 'server',
    scope: 'server',
    of: notifyServer,
    name: 'this server',
    menu: { targets: ['server', 'p2p_server'], noun: () => 'Server' },
  }),
  {
    id: 'server_moderator_setup',
    title: 'Set up two-factor',
    scope: 'server',
    group: 'settings',
    icon: ShieldCheck,
    targets: ['server'],
    order: 209,
    wrap: true,
    subtitle: ctx => {
      const server = hostedTile(ctx)
      const detail = server && ctx.s.servers[server]
      return serverBanner(detail ? labelsOf(ctx)(serverName(detail)) : 'This server')
    },
    available: ctx => {
      const server = hostedTile(ctx)
      return (
        signedIn(ctx.s) &&
        server !== null &&
        (ctx.s.servers[server]?.moderation_masked ?? 0n) !== 0n
      )
    },
    run: ctx =>
      ctx.acct.store
        .getState()
        .openDialog({ kind: 'settings', section: 'security', focus: 'totp_on' }),
  },
  {
    id: 'server.mod_totp',
    title: 'Require two-factor for moderators',
    scope: 'server',
    group: 'settings',
    icon: ShieldCheck,
    targets: ['server'],
    menu: false,
    available: ctx => {
      const server = hostedTile(ctx)
      return (
        signedIn(ctx.s) &&
        server !== null &&
        ctx.s.servers[server]?.mod_totp !== undefined &&
        (hasPerm(serverAdminPerms(ctx.s, server), Perm.ManageServer) ||
          canRemoveRequirement(ctx.s, server))
      )
    },
    run: ctx => {
      const server = hostedTile(ctx)
      if (server)
        ctx.acct.store.getState().openDialog({ kind: 'server_settings', server, section: 'safety' })
    },
  },
  {
    id: 'onboarding.guide',
    title: 'Server guide',
    icon: BookOpen,
    scope: 'server',
    targets: ['server', 'p2p_server'],
    order: 203,
    available: ctx => {
      const guide = serverGuide(ctx)?.data.get()
      return guide?.me.state === 'in' && hasWelcome(guide.config)
    },
    run: ctx => serverGuide(ctx)?.open('welcome'),
  },
  {
    id: 'onboarding.customize',
    title: 'Channels and roles',
    keywords: ['browse', 'show all channels'],
    icon: CheckCheck,
    scope: 'server',
    targets: ['server', 'p2p_server'],
    order: 204,
    available: ctx => serverGuide(ctx)?.data.get()?.me.state === 'in',
    run: ctx => serverGuide(ctx)?.open('browse'),
  },
  {
    id: 'server.leaderboard',
    title: 'Leaderboard',
    keywords: ['XP', 'levels', 'rank', 'counters'],
    icon: Trophy,
    scope: 'server',
    targets: ['server', 'p2p_server'],
    order: 205,
    available: ctx => {
      const place = standingsPlace(ctx)
      return !!place && canSeeLeaderboard(place)
    },
    run: ctx => {
      const place = standingsPlace(ctx)
      if (place?.kind === 'p2pRoom')
        place.app.p2p.openDialog({ kind: 'leaderboard', room: place.room })
      else if (place)
        place.account.store.getState().openDialog({ kind: 'leaderboard', server: place.server })
    },
  },
  {
    id: 'waiting_list',
    title: 'Waiting list',
    keywords: ['join applications', 'review', 'approval'],
    label: ctx => notAName(`Waiting (${waitingCount(ctx)})`),
    icon: DoorOpen,
    scope: 'server',
    group: 'settings',
    targets: ['server', 'p2p_server'],
    order: 205,
    available: ctx => waitingCount(ctx) > 0,
    run: ctx => {
      const peer = peerTile(ctx)
      if (peer)
        return peer.app.p2p.openDialog({
          kind: 'server_settings',
          room: peer.v.id,
          tab: 'onboarding',
        })
      const server = hostedTile(ctx)
      if (server)
        ctx.acct.store
          .getState()
          .openDialog({ kind: 'server_settings', server, section: 'onboarding' })
    },
  },
  {
    id: 'server_settings',
    title: 'Server settings',
    label: ({ via }) => unnamed(via === 'menu' ? 'Server Settings' : 'Server settings'),
    scope: 'server',
    group: 'settings',
    icon: Settings,
    targets: ['server', 'p2p_server'],
    order: 210,
    available: ctx => {
      if (ctx.target.kind === 'p2p_server') return peerTile(ctx)?.v.me === 'join'
      const server = hostedTile(ctx)
      return (
        signedIn(ctx.s) &&
        server !== null &&
        (serverAdminPerms(ctx.s, server) !== 0n || canRemoveRequirement(ctx.s, server))
      )
    },
    run: ctx => {
      const t = ctx.target.kind === 'p2p_server' ? peerTile(ctx) : null
      if (t) return t.app.p2p.openDialog({ kind: 'server_settings', room: t.v.id })
      const server = hostedTile(ctx)
      if (server) ctx.acct.store.getState().openDialog({ kind: 'server_settings', server })
    },
  },
  {
    id: 'server_frames',
    title: 'Widgets',
    keywords: ['embed', 'frame', 'iframe'],
    scope: 'server',
    group: 'settings',
    icon: AppWindow,
    targets: ['server', 'p2p_server'],
    order: 204,
    available: ctx => {
      if (ctx.target.kind === 'p2p_server') {
        const t = bridged(ctx)
        return !!t && viewCan(t.v, P.ManageServer)
      }
      const server = ctx.target.kind === 'server' ? railServer(ctx) : ctx.server
      return (
        signedIn(ctx.s) &&
        server !== null &&
        ctx.s.settings.widgets !== false &&
        hasPerm(serverAdminPerms(ctx.s, server), Perm.ManageServer)
      )
    },
    run: async ctx => {
      const t = bridged(ctx)
      if (t) return t.app.p2p.openDialog({ kind: 'server_settings', room: t.v.id, tab: 'visitors' })
      const server = ctx.target.kind === 'server' ? railServer(ctx) : ctx.server
      if (!server) return
      const { openServer, openDialog } = ctx.acct.store.getState()
      if (!ctx.s.servers[server]) await openServer(server)
      openDialog({ kind: 'server_settings', server, section: 'widgets' })
    },
  },
  {
    id: 'server_profile',
    title: 'Edit Server Profile',
    scope: 'server',
    group: 'settings',
    icon: IdCard,
    targets: ['server', 'p2p_server'],
    order: 205,
    available: ctx => {
      const t = peerTile(ctx)
      if (t) return editsRoomProfile(t.v)
      if (ctx.target.kind === 'p2p_server') return false
      const server = ctx.target.kind === 'server' ? railServer(ctx) : ctx.server
      return server !== null && signedIn(ctx.s) && mayEditProfile(ctx.s, server)
    },
    run: ctx => {
      const t = peerTile(ctx)
      if (t) return t.app.p2p.openDialog({ kind: 'server_profile', room: t.v.id })
      const server = ctx.target.kind === 'server' ? railServer(ctx) : ctx.server
      if (server) ctx.acct.store.getState().openDialog({ kind: 'server_profile', server })
    },
  },
  {
    id: 'audit_log',
    title: 'Open audit log',
    scope: 'server',
    icon: FileClock,
    available: may(Perm.ViewAuditLog),
    run: ({ acct, server }) => {
      if (server) acct.store.getState().openDialog({ kind: 'audit_log', server })
    },
  },
  {
    id: 'webhooks',
    title: 'Manage webhooks',
    label: ({ via }) => unnamed(via === 'menu' ? 'Webhooks' : 'Manage webhooks'),
    scope: 'server',
    icon: Webhook,
    keywords: ['integrations', 'bots'],
    targets: ['server', 'channel', 'p2p_server', 'p2p_channel'],
    order: 212,
    available: ctx => hooksAt(ctx) !== null,
    run: ctx => hooksAt(ctx)?.(),
  },
  {
    id: 'timeout_member',
    title: 'Time out a member',
    scope: 'server',
    icon: Timer,
    danger: true,
    keywords: ['mute', 'moderation'],
    args: [usernameStep],
    available: may(Perm.TimeoutMembers),
    run: ({ acct, s, server }, { value }) => {
      if (server)
        openTimeout(
          HostedServer.open(acct, server),
          username(value),
          userRefFor(s, username(value))
        )
    },
  },
  {
    id: 'untimeout',
    title: 'Remove timeout',
    scope: 'server',
    icon: TimerOff,
    available: may(Perm.TimeoutMembers),
    expand: ctx => {
      const { s, server } = ctx
      const say = markedLabelsOf(ctx)
      return server === null
        ? []
        : Object.keys(s.timeouts[server] ?? {}).map(name => ({
            key: `${server}_${name}`,
            label: labelWith`Remove timeout: ${say(personCalled(userRefFor(s, name).display_name, name))}`,
            name: true,
            args: { server, user: name },
          }))
    },
    run: ({ acct, s, server: here }, { server, user }) => {
      if (server === here && Object.keys(s.timeouts[server] ?? {}).includes(user))
        void acct.store.getState().removeTimeout(server, user)
    },
  },
  {
    id: 'leave_server',
    unavailable: ({ s, server, target }) =>
      server && target.kind !== 'p2p_server' ? leaveBlock(s, server) : null,
    title: 'Leave this server',
    label: ({ via }) => unnamed(via === 'menu' ? 'Leave Server' : 'Leave this server'),
    scope: 'server',
    icon: LogOut,
    danger: true,
    targets: ['server', 'p2p_server'],
    order: 950,
    args: [
      {
        kind: 'confirm',
        title: 'Leave Server',
        body: ctx => {
          if (ctx.target.kind !== 'p2p_server')
            return 'Leave this server? You can join it again later.'
          const name = ctx.s.streamer ? 'this server' : ctx.target.v.name
          return `Leave ${name}? Someone who can invite has to let you in again.`
        },
        confirm: 'Leave',
      },
    ],
    available: ({ s, server, target, identity }) => {
      if (target.kind === 'p2p_server')
        return !!identity && (target.v.me === 'join' || target.v.me === 'invite')
      return (
        server !== null &&
        server !== 'rchat' &&
        (target.kind === 'server'
          ? serverNames(s).includes(server)
          : signedIn(s) && !!s.me?.servers.some(x => x.name === server))
      )
    },
    run: ({ acct, server, target, identity }) => {
      if (target.kind === 'p2p_server') void identity?.p2pServer.leave(target.v.id)
      else if (server) void acct.store.getState().leaveServer(server)
    },
  },
  {
    id: 'poll',
    title: 'Create poll',
    scope: 'channel',
    icon: BarChart3,
    keywords: ['vote', 'survey'],
    slash: 'poll',
    available: ctx => pollTarget(ctx) !== null,
    run: ctx => {
      const target = pollTarget(ctx)
      if (target) openPollFromPalette(target, ctx.acct)
    },
  },
  {
    id: 'embed',
    title: 'Create embed',
    scope: 'channel',
    icon: PanelTop,
    keywords: ['card', 'rich'],
    available: ctx => composerTarget(ctx) !== null,
    run: () => askEmbed(),
  },
  {
    id: 'call',
    title: 'Call',
    label: ctx => called(ctx, 'Call'),
    scope: 'dm',
    icon: Phone,
    name: true,
    available: callable,
    run: ({ acct, dm }) => {
      if (dm) void acct.store.getState().startCall(dm.id, false)
    },
  },
  {
    id: 'video_call',
    title: 'Video call',
    label: ctx => called(ctx, 'Video call'),
    scope: 'dm',
    icon: Video,
    name: true,
    available: callable,
    run: ({ acct, dm }) => {
      if (dm) void acct.store.getState().startCall(dm.id, true)
    },
  },
  {
    id: 'close_dm',
    title: 'Close this DM',
    label: ({ via }) => unnamed(via === 'menu' ? 'Close DM' : 'Close this DM'),
    scope: 'dm',
    icon: X,
    targets: ['dm'],
    order: 310,
    available: ctx =>
      ctx.target.kind === 'dm' ? ctx.target.where === 'sidebar' && signedIn(ctx.s) : inDm(ctx),
    run: ({ acct, dm }) => {
      if (dm) void acct.store.getState().closeDm(dm.id)
    },
  },
]
