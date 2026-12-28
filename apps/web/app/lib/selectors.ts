// Pure reads of the store state, used in component selectors and by the store itself.

import { guestRef, isGuestName, voiceSelf } from './guest_voice'
import { voiceLimitReached } from './voice_capacity'
import { anyDmUnread, unreadServers } from './lists'
import { dmSections, folderChildren, folderTitle, railNames, type Folder } from './nav_layout'
import {
  groupKindsShown,
  mutedOf,
  pingShown,
  resolve as resolveNotify,
  unreadShown,
  type NotifyPrefs,
  type NotifyScope,
} from './notify'
import { NO_PINGS, pingCount, shownPings, type Pings } from './pings'
import { markTargets } from './reads'
import {
  NO_GROUP_PINGS,
  groupBadges,
  groupHighlights,
  groupPillKeys,
  type GroupPings,
} from './group_pings'
import { lockState } from './profile_reset'
import { CAN_ALL, canOf, hostedMask, type ChannelCan } from './channel_perms'
import { hasBit, type Rank } from './perms'
import { shownOnlineIn } from './place/features'
import { STAFF, memberRank, outranks, outranksKnown, roleRank } from './hierarchy'
import { canChangeRole, memberPerms, rolePerms, type Order } from './rules'
import { shownParts } from './server_profile'
import type { ConfigSource } from './config_transfer'
import { running, type Timeout } from './timeouts'
import { iconKind } from './server_about'
import type { RChatState } from './store_types'
import { badgePings as p2pBadgePings, dmUnread as p2pDmUnread, listedPeers } from './p2p/alerts'
import type { P2pState } from './p2p/app/store'
import { ALL_PERMS, CHANGE_PROFILE, Perm } from './types'
import type { Member, Message, Role, ServerSummary, UserRef } from './types'
import { hostedShown, lookOf, type Look } from './role_looks'
import { time } from './platform/time'

const nameIndex = new WeakMap<readonly UserRef[], Map<string, UserRef>>()

export const byUsername = <T extends UserRef>(list: readonly T[]): Map<string, T> => {
  let index = nameIndex.get(list)
  if (!index) {
    index = new Map(list.map(m => [m.username, m]))
    nameIndex.set(list, index)
  }
  return index as Map<string, T>
}

export const memberState = (
  s: Pick<RChatState, 'members' | 'memberInfo'>,
  server: string,
  username: string
): Member | null | undefined => {
  const list = s.members[server]?.list
  const listed = list ? byUsername(list).get(username) : undefined
  if (listed) return listed
  const known = s.memberInfo[server]
  return known && Object.hasOwn(known, username) ? known[username] : undefined
}

export const memberOf = (s: RChatState, server: string, username: string): Member | undefined =>
  memberState(s, server, username) ?? undefined

// The permissions a timed-out member keeps: only those that read.
export const TIMED_OUT_PERMS = Perm.ViewAuditLog

// Your own permissions in `server` as a member; while you are timed out, only the read ones.
export const serverAdminPerms = (s: RChatState, server: string): bigint => {
  const { me } = s
  if (!me) return 0n
  const row = memberOf(s, server, me.username)
  const perms = row
    ? memberPerms(row, s.servers[server]?.roles ?? [])
    : (me.servers.find(x => x.name === server)?.is_admin ?? false)
      ? ALL_PERMS
      : 0n
  const active = perms & ~(s.servers[server]?.moderation_masked ?? 0n)
  return myTimeoutEnds(s, server) === null ? active : active & TIMED_OUT_PERMS
}

// A creator whose moderator tools are disabled can still turn the requirement off.
export const canRemoveRequirement = (s: RChatState, server: string) => {
  const detail = s.servers[server]
  return (
    !!s.me &&
    detail?.creator === s.me.username &&
    (detail.mod_totp === true || detail.roles.some(role => role.requires_totp))
  )
}

export const myRolePerms = (s: RChatState, server: string): bigint =>
  rolePerms(s.me ? memberOf(s, server, s.me.username) : undefined, s.servers[server]?.roles ?? []) &
  ~(s.servers[server]?.moderation_masked ?? 0n)

export const myPerms = (s: RChatState, server: string): bigint =>
  s.me?.is_site_admin ? ALL_PERMS : serverAdminPerms(s, server)

// Your rank in `server`, when it orders its roles and your own roles are loaded.
export const myRank = (s: RChatState, server: string): Rank | undefined => {
  const detail = s.servers[server]
  if (!s.me || detail?.roles_version === undefined) return undefined
  if (s.me.is_site_admin) return STAFF
  const mine = memberState(s, server, s.me.username)
  return mine ? memberRank(mine, detail.roles) : undefined
}

// Your rank and that of `username` in `server`, once its role order decides who may moderate
// whom. Someone whose roles are not loaded counts as outside the server; the server decides.
export const orderWith = (s: RChatState, server: string, username: string): Order | undefined => {
  const detail = s.servers[server]
  const mine = myRank(s, server)
  if (!detail?.roles_order_confirmed || !mine) return undefined
  return { mine, theirs: memberRank(memberState(s, server, username), detail.roles) }
}

// Whether you rank above `username` in `server`, as far as the loaded roles say.
export const outranksMember = (s: RChatState, server: string, username: string): boolean =>
  outranksKnown(myRank(s, server), memberState(s, server, username), s.servers[server]?.roles)

// What the viewer holds in a hosted channel. Outside a server (a DM) nothing is held back.
export const channelCan = (
  s: RChatState,
  server: string | null,
  channelId: number | null
): ChannelCan => (server === null ? CAN_ALL : canOf(channelMask(s, server, channelId)))

// The mask behind `channelCan`.
export const channelMask = (s: RChatState, server: string, channelId: number | null): bigint =>
  hostedMask(
    s.servers[server],
    channelId,
    myPerms(s, server),
    s.me?.servers.some(x => x.name === server) ?? false
  )

// An existing voice identity keeps its seat. Move members bypasses the channel's limit;
// the site's advertised room size applies to everyone taking a new seat.
export const hostedVoiceFull = (s: RChatState, server: string, id: number): boolean => {
  const users = s.voiceUsers[id]
  if (!users?.length || s.voice?.channelId === id) return false
  const self = voiceSelf(s)
  if (self !== null && users.includes(self)) return false
  if (voiceLimitReached(users.length, s.instance?.limits?.voice_room_max ?? 0)) return true
  const channel = s.servers[server]?.channels.find(c => c.id === id)
  return (
    voiceLimitReached(users.length, channel?.user_limit ?? 0) &&
    (!s.me || !hasBit(channelMask(s, server, id), Perm.MoveMembers))
  )
}

// What a member holding `roleIds` looks like: the name color and icon of their first roles in
// display order that give them.
export const roleLook = (roles: Role[] | undefined, roleIds: number[]): Look =>
  lookOf(hostedShown(roles), roleIds)

export const roleColor = (roles: Role[] | undefined, roleIds: number[]): string | undefined =>
  roleLook(roles, roleIds).color

export const isUnread = (s: RChatState, scope: string): boolean => {
  const r = s.reads[scope]
  return !!r && r.latest > r.lastRead
}

export const serverNames = (s: RChatState) =>
  s.me ? s.me.servers.map(x => x.name) : s.guest ? s.guestServers : []

export const configSourceOf = (s: RChatState): ConfigSource => ({
  theme: s.theme,
  streamer: s.streamer,
  appearOffline: s.me ? s.me.appear_offline : null,
  layout: s.me || s.guest ? s.layout : null,
  notify: s.me || s.guest ? s.notifyPrefs : null,
  emoji: s.me ? s.emoji : null,
  calls: s.me ? s.callRoute : null,
  typing: s.me || s.guest ? s.typingOn : null,
  animations: s.me || s.guest ? s.anim : null,
  profanity: s.me || s.guest ? s.profanityOn : null,
  spoilers: s.me || s.guest ? s.showSpoilers : null,
  relays: s.me ? s.relayPrefs : null,
})

export const railOrder = (s: RChatState) => railNames(serverNames(s), s.layout.servers)

export interface RailServer {
  name: string
  display_name: string
  creator: string | null
}

// How a hosted server's icon is drawn and on what color: its detail when loaded, else the
// server list's row.
const listRows = new WeakMap<readonly ServerSummary[], Map<string, ServerSummary>>()
const listRow = (s: Pick<RChatState, 'me'>, name: string) => {
  const list = s.me?.servers
  if (!list) return undefined
  let rows = listRows.get(list)
  if (!rows) {
    rows = new Map(list.map(x => [x.name, x]))
    listRows.set(list, rows)
  }
  return rows.get(name)
}

export const serverIconKind = (s: Pick<RChatState, 'me' | 'servers'>, name: string) =>
  iconKind(s.servers[name]?.icon_kind ?? listRow(s, name)?.icon_kind)

// The id of a hosted server's uploaded picture; null without one.
export const serverIconImage = (s: Pick<RChatState, 'me' | 'servers'>, name: string) =>
  (s.servers[name] ? s.servers[name].icon_image : listRow(s, name)?.icon_image) ?? null

export const serverIconColor = (s: Pick<RChatState, 'me' | 'servers'>, name: string) =>
  (s.servers[name] ? s.servers[name].banner_color : listRow(s, name)?.banner_color) ?? null

type RailSource = Pick<RChatState, 'me' | 'guest' | 'guestServers' | 'guestNames' | 'servers'>

// The server a signed-in user previews: open without membership (only public servers; the
// server enforces it). It has a temporary rail icon and a join bar. It is forgotten when the view
// moves away.
export const previewServer = (s: RChatState): string | null => {
  const v = s.view
  if (!s.me || s.guest || v?.kind !== 'channel') return null
  return s.me.servers.some(x => x.name === v.server) ? null : v.server
}

export const railServers = (s: RailSource): RailServer[] =>
  s.me
    ? s.me.servers.map(({ name, display_name, creator }) => ({ name, display_name, creator }))
    : (s.guest ? s.guestServers : []).map(name => ({
        name,
        display_name: s.servers[name]?.display_name ?? s.guestNames[name] ?? name,
        creator: s.servers[name]?.creator ?? null,
      }))

export const folderLabel = (s: RailSource, folder: Folder, name = folder.name) =>
  folderTitle(
    name,
    folderChildren(folder, new Map(railServers(s).map(x => [x.name, x.display_name])))
  )

export const dmView = (s: RChatState) => dmSections(s.dms, s.layout)

// Mutes are pruned by a timer when they end, so `notifyPrefs` changes whenever the answer does.
export const scopeMuted = (s: RChatState, scope: NotifyScope) =>
  mutedOf(s.notifyPrefs, scope, time().now())

export const scopeRule = (s: RChatState, scope: NotifyScope) =>
  resolveNotify(s.notifyPrefs, scope, time().now())

// Unread dots: a muted channel, DM or server shows none.
export const scopeUnread = (s: RChatState, scope: string): boolean =>
  isUnread(s, scope) &&
  unreadShown(s.notifyPrefs, scope, s.reads[scope]?.server ?? null, time().now())

// Each account has its own immutable set of read marks. Visiting another account
// must not evict these results, or keep a signed-out account alive.
interface UnreadMemo {
  prefs: NotifyPrefs
  servers?: Set<string>
  dms?: boolean
  tiles?: WeakMap<
    P2pConversations['rooms'],
    {
      pings: Pings
      contacts: P2pConversations['contacts']
      tile: DmTileCounts
    }
  >
}
const unreadByReads = new WeakMap<RChatState['reads'], UnreadMemo>()
function unreadMemo(s: RChatState): UnreadMemo {
  const known = unreadByReads.get(s.reads)
  if (known?.prefs === s.notifyPrefs) return known
  const memo = { prefs: s.notifyPrefs }
  unreadByReads.set(s.reads, memo)
  return memo
}

export const serverUnread = (s: RChatState, name: string): boolean => {
  const now = time().now()
  const prefs = s.notifyPrefs
  if (mutedOf(prefs, { kind: 'server', name }, now)) return false
  const detail = s.servers[name]
  if (detail)
    return detail.channels.some(
      c => c.kind === 'text' && isUnread(s, `c${c.id}`) && unreadShown(prefs, `c${c.id}`, name, now)
    )
  const memo = unreadMemo(s)
  memo.servers ??= unreadServers(s.reads, (scope, r) =>
    unreadShown(prefs, scope, r.server ?? null, now)
  )
  return memo.servers.has(name)
}

export const dmsUnread = (s: RChatState): boolean => {
  const memo = unreadMemo(s)
  if (memo.dms === undefined) {
    const now = time().now()
    memo.dms = anyDmUnread(s.reads, scope => unreadShown(memo.prefs, scope, null, now))
  }
  return memo.dms
}

// What "Mark as read" would send (see `markTargets`); empty means there is nothing to mark.
export const scopeMarkTargets = (s: RChatState, scope: string) =>
  markTargets(s.reads, s.pings, x => x === scope)

export const serversMarkTargets = (s: RChatState, names: readonly string[]) => {
  const wanted = new Set(names)
  const channels = new Set<string>()
  for (const name of names)
    for (const c of s.servers[name]?.channels ?? []) if (c.kind === 'text') channels.add(`c${c.id}`)
  return markTargets(
    s.reads,
    s.pings,
    (scope, server) =>
      scope[0] === 'c' && ((server !== null && wanted.has(server)) || channels.has(scope))
  )
}

export const dmsMarkTargets = (s: RChatState) => markTargets(s.reads, s.pings, x => x[0] === 'd')

// Every DM and every channel of a server the account is in (not a previewed one).
export const allMarkTargets = (s: RChatState) => {
  const mine = new Set(serverNames(s))
  const channels = new Set<string>()
  for (const name of mine)
    for (const c of s.servers[name]?.channels ?? []) if (c.kind === 'text') channels.add(`c${c.id}`)
  return markTargets(
    s.reads,
    s.pings,
    (scope, server) =>
      scope[0] === 'd' ||
      (scope[0] === 'c' && (server !== null ? mine.has(server) : channels.has(scope)))
  )
}

// Either key can be shared by accounts. Keep results only while both inputs
// are live, even when one is the shared empty ping list.
function pairedMemo<A extends object, B extends object, V>() {
  const cache = new WeakMap<A, WeakMap<B, V>>()
  return (key: A) => {
    let nested = cache.get(key)
    if (!nested) {
      nested = new WeakMap()
      cache.set(key, nested)
    }
    return nested
  }
}

const pingMemo = pairedMemo<
  GroupPings,
  Pings,
  {
    reads?: RChatState['reads']
    prefs: NotifyPrefs
    shown: Pings
  }
>()

// The pings that badge: all of them except in scopes set to "Nothing", plus unread messages that
// ping you through group mentions the server's suppress settings let through.
export const badgePings = (s: RChatState): Pings => {
  const { pings, groupPings, reads, notifyPrefs: prefs } = s
  if (pings === NO_PINGS && groupPings === NO_GROUP_PINGS) return pings
  const memo = pingMemo(groupPings)
  const known = memo.get(pings)
  if (known?.prefs === prefs && (!known.reads || known.reads === reads)) return known.shown
  const groups = groupBadges(
    groupPings,
    scope => reads[scope]?.lastRead ?? 0,
    (server, kinds) => groupKindsShown(prefs, server, kinds).length > 0
  )
  const all = Object.keys(groups).length ? { ...pings, ...groups } : pings
  const shown = shownPings(all, (scope, server) => pingShown(prefs, scope, server))
  memo.set(pings, { prefs, reads: Object.keys(groupPings).length ? reads : undefined, shown })
  return shown
}

const mentionsByPings = pairedMemo<
  Pings,
  RChatState['servers'],
  {
    prefs: NotifyPrefs
    details: RChatState['servers']
    scopes: Set<string>
    servers: Set<string>
    dm: boolean
  }
>()

export function unreadMentions(s: RChatState) {
  const pings = badgePings(s)
  const memo = mentionsByPings(pings)
  const known = memo.get(s.servers)
  if (known?.prefs === s.notifyPrefs) return known
  const scopes = new Set<string>()
  const servers = new Set<string>()
  let dm = false
  const now = time().now()
  for (const [key, p] of Object.entries(pings)) {
    if (!p.lastMention && key !== 'g' + p.scope) continue
    if (!unreadShown(s.notifyPrefs, p.scope, p.server, now)) continue
    const detail = p.server ? s.servers[p.server] : undefined
    if (detail && !detail.channels.some(c => c.kind === 'text' && p.scope === 'c' + c.id)) continue
    scopes.add(p.scope)
    if (p.server) servers.add(p.server)
    else if (p.scope.startsWith('d')) dm = true
  }
  const result = { prefs: s.notifyPrefs, details: s.servers, scopes, servers, dm }
  memo.set(s.servers, result)
  return result
}

// Your side of group mentions in `server`, for highlights and pills.
const groupSelf = (s: RChatState, server: string | null) => ({
  username: s.me?.username ?? '',
  member: !!s.me && server !== null && serverNames(s).includes(server),
  online: shownOnlineIn(s, server),
  roleIds: s.me && server !== null ? (memberOf(s, server, s.me.username)?.role_ids ?? null) : null,
})

export const groupMentionsMe = (s: RChatState, m: Message): boolean =>
  !!m.group_mentions?.length && groupHighlights(m, groupSelf(s, messageServer(s, m)))

// `name\nkey` lines for the group mention pills of a message (stable string for selectors).
export const groupPills = (s: RChatState, m: Message): string => {
  if (!m.group_mentions?.length) return ''
  const server = messageServer(s, m)
  return groupPillKeys(m.group_mentions, server ? s.servers[server]?.roles : undefined)
}

// Server and channel rows all ask about the same visible pings. Index them once,
// rolling thread and group buckets up to the scope stored on each ping.
const totalsByPings = new WeakMap<
  Pings,
  {
    scopes: Map<string, number>
    servers: Map<string, number>
    dms: number
    all: number
  }
>()

function pingTotals(s: RChatState) {
  const pings = badgePings(s)
  const known = totalsByPings.get(pings)
  if (known) return known
  const scopes = new Map<string, number>()
  const servers = new Map<string, number>()
  let dms = 0
  let all = 0
  for (const ping of Object.values(pings)) {
    const { scope, server } = ping
    const n = pingCount(ping)
    scopes.set(scope, (scopes.get(scope) ?? 0) + n)
    if (server !== null) servers.set(server, (servers.get(server) ?? 0) + n)
    if (scope[0] === 'd' || scope === 'friends') dms += n
    all += n
  }
  const totals = { scopes, servers, dms, all }
  totalsByPings.set(pings, totals)
  return totals
}

export const scopePingCount = (s: RChatState, scope: string) => pingTotals(s).scopes.get(scope) ?? 0

export const serverPingCount = (s: RChatState, name: string) => pingTotals(s).servers.get(name) ?? 0

// The DM button's count: DM pings plus friend requests and accepted requests.
export const dmPingCount = (s: RChatState) => pingTotals(s).dms

// The P2P conversations the DM tile counts with the instance's.
export type P2pConversations = Pick<P2pState, 'rooms' | 'contacts'>

export interface DmTileCounts {
  // The instance's DM and friend pings and the P2P conversations' pings.
  pings: number
  // An unread DM there or in a P2P conversation.
  unread: boolean
}

// The DM tile's badge and dot, computed again only when what they count changes.
export const dmTile = (s: RChatState, p2p: P2pConversations): DmTileCounts => {
  const pings = badgePings(s)
  const memo = unreadMemo(s)
  memo.tiles ??= new WeakMap()
  const known = memo.tiles.get(p2p.rooms)
  if (known?.pings === pings && known.contacts === p2p.contacts) return known.tile
  const listed = listedPeers(p2p.contacts)
  const tile = {
    pings: dmPingCount(s) + p2pBadgePings(p2p.rooms, s.notifyPrefs, listed),
    unread: dmsUnread(s) || p2pDmUnread(p2p.rooms, s.notifyPrefs, listed),
  }
  memo.tiles.set(p2p.rooms, { pings, contacts: p2p.contacts, tile })
  return tile
}

export const allPings = (s: RChatState) => pingTotals(s).all

export const messageServer = (s: RChatState, m: Message): string | null => {
  if (m.channel_id === null) return null
  const v = s.view
  if (v?.kind === 'channel' && s.servers[v.server]?.channels.some(c => c.id === m.channel_id))
    return v.server
  for (const [name, detail] of Object.entries(s.servers))
    if (detail.channels.some(c => c.id === m.channel_id)) return name
  return null
}

const knowsUser = (s: RChatState, m: Message, server: string | null, name: string) => {
  if (s.me?.username === name || m.author.username === name) return true
  if (m.dm_id !== null) return s.dms.some(d => d.id === m.dm_id && d.other.username === name)
  if (server === null) return false
  const list = s.members[server]?.list
  if (list && byUsername(list).has(name)) return true
  return !!s.memberInfo[server]?.[name]
}

// Usernames this message mentions that are known members (or DM participants), newline-joined
// so the selector result is a stable string.
export const knownMentions = (s: RChatState, m: Message, candidates: string[]) => {
  if (!candidates.length) return ''
  const server = messageServer(s, m)
  return candidates.filter(n => knowsUser(s, m, server, n)).join('\n')
}

// Stable fallbacks, so a selector for an unknown user returns the same object every time.
const fallbackRefs = new Map<string, UserRef>()

export const userRefFor = (s: RChatState, username: string): UserRef => {
  if (s.me?.username === username) return s.me
  if (isGuestName(username)) {
    let ref = fallbackRefs.get(username)
    if (!ref) {
      if (fallbackRefs.size > 1000) fallbackRefs.clear()
      ref = guestRef(username)
      fallbackRefs.set(username, ref)
    }
    return ref
  }
  const dm = s.dms.find(d => d.other.username === username)
  if (dm) return dm.other
  for (const cache of Object.values(s.members)) {
    const m = byUsername(cache.list).get(username)
    if (m) return m
  }
  for (const known of Object.values(s.memberInfo)) {
    const m = Object.hasOwn(known, username) ? known[username] : null
    if (m) return m
  }
  for (const cache of Object.values(s.interacted)) {
    const u = byUsername(cache.list).get(username)
    if (u) return u
  }
  let ref = fallbackRefs.get(username)
  if (!ref) {
    if (fallbackRefs.size > 1000) fallbackRefs.clear()
    ref = {
      username,
      display_name: username,
      avatar_kind: 'identicon',
      avatar_color: null,
      avatar_image: null,
    }
    fallbackRefs.set(username, ref)
  }
  return ref
}

export const changeableRoles = (s: RChatState, server: string, username: string): Role[] => {
  const roles = s.servers[server]?.roles ?? []
  const perms = myPerms(s, server)
  const siteAdmin = s.me?.is_site_admin ?? false
  const target = memberPerms(memberOf(s, server, username), roles)
  const self = s.me?.username === username
  const held = memberOf(s, server, username)?.role_ids ?? []
  const limits = s.servers[server]?.role_limits
  const grants = limits?.channel_grants ?? []
  const denies = limits?.channel_denies ?? []
  const rank = myRank(s, server)
  const order = orderWith(s, server, username)
  return roles.filter(r =>
    canChangeRole(
      perms,
      siteAdmin,
      r.perms,
      held.includes(r.id),
      self,
      target,
      (held.includes(r.id) ? denies : grants).includes(r.id),
      { below: !rank || outranks(rank, roleRank(r)), order }
    )
  )
}

// When your timeout in `server` ends (ms), while it runs.
export const myTimeoutEnds = (
  s: Pick<RChatState, 'me'>,
  server: string | null | undefined,
  now = time().now()
): number | null => {
  if (!server || !s.me) return null
  const until = s.me.servers.find(x => x.name === server)?.timed_out_until
  return until != null && until * 1000 > now ? until * 1000 : null
}

// The running timeout of `username` in `server` as moderators see it.
export const memberTimeout = (
  s: Pick<RChatState, 'timeouts'>,
  server: string | null | undefined,
  username: string,
  now = time().now()
): Timeout | null => {
  const t = server ? s.timeouts[server]?.[username] : undefined
  return running(t, now) ? t : null
}

// Users muted by a timeout in voice channel `channelId`.
export const voiceMutedIn = (s: Pick<RChatState, 'voiceMuted'>, channelId: number | null) =>
  channelId === null ? EMPTY_NAMES : (s.voiceMuted[channelId] ?? EMPTY_NAMES)

// Guests staff muted for everyone in voice channel `channelId`.
export const voiceHushedIn = (s: Pick<RChatState, 'voiceHushed'>, channelId: number | null) =>
  channelId === null ? EMPTY_NAMES : (s.voiceHushed[channelId] ?? EMPTY_NAMES)

const EMPTY_NAMES: string[] = []

// Whether you may open your own profile of `server`: a signed-in member who is not timed out
// and holds Change server profile there (as far as the server's details say), while the site
// and the server show server profiles.
export const mayEditProfile = (s: RChatState, server: string) =>
  !!s.me &&
  !s.guest &&
  s.me.servers.some(x => x.name === server) &&
  shownParts(s, server).rest &&
  myTimeoutEnds(s, server) === null &&
  hasBit(s.servers[server]?.my_perms ?? CHANGE_PROFILE, CHANGE_PROFILE)

// Whether a moderator with the right may reset server profiles in `server` at all.
export const profilesShown = (s: RChatState, server: string) => shownParts(s, server).rest

// Whether a moderator's lock on a member's server profile runs, as far as this client has
// learned (their card, or a lock set from here).
export const profileLockedFor = (
  s: Pick<RChatState, 'profileLocks'>,
  server: string,
  username: string,
  now = time().now()
) => lockState(s.profileLocks[server]?.[username], Math.floor(now / 1000)).locked
