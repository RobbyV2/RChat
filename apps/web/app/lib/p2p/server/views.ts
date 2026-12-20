import { FORUMS_ENABLED } from '../../forum/rules'
import { expired } from '../disappear'
import * as transferOps from './transfer'
import { sealState } from './seals'
import { roomOutHooks } from '../out_hooks'
import { peerPoll } from '../polls'
import { shownPreviews } from '../sender_previews'
import { visibleCards } from '../embed_removal'
import { groupRows, shownGroups } from '../group_mentions'
import { adminRules, embedsShow, hookManagerBits } from '../acl/rules'
import { roomHooks } from '../hooks'
import { withAlts } from '../../alt_text'
import { mayUnban, outranks as above } from '../../perms'
import {
  textOnlyRules,
  everyoneSees,
  restricts,
  rulesOf,
  skipsSlowMode,
  tiered,
  timedBans,
  timeouts,
  type Rank,
} from '../acl/rules'
import type { MemberSum, Summary } from '../acl/summary'
import { cleanName } from '../keys'
import { roomLock, shownRoomProfile } from '../../profile_reset'
import { identityPic } from '../../profile_fields'
import { storeRegister } from '../../sealing'
import type { Shown } from '../acl_room'
import type { PingDisplay, PingRec } from '../inbox'
import { getEvents } from '../dag'
import { serverWire, type EventRecord, type OutboxRecord, type RoomRecord } from '../db'
import { reactionsOf, sharedReactionTarget, type P2pMessage } from '../dm'
import { around, type PageOpts } from '../jump'
import { replyPings, type MsgContent } from '../content'
import { isLate } from '../event_v1'
import { clip } from '../rate'
import type { Local } from '../limits'
import {
  can,
  chanFactsOf,
  adminActsOf,
  channelMaskOf,
  channelPermsOf,
  channelsOf,
  forumAccess,
  historyFor,
  historyOf,
  mayResetProfile,
  memberOf,
  membershipOf,
  mayChangeProfile,
  membersOf,
  nameOf,
  P,
  permsOf,
  roleRank,
  rolesOf,
  searchBits,
  systemLine,
  systemOf,
  systemPick,
  topRoleOf,
  type Membership,
  type SystemContent,
} from '../state'
import type { ServerCtx } from './context'
import { verifyState } from './checkpoints'
import type { Verify } from '../acl_room_checkpoint'
import { p2pAbout } from '../../server_about'
import { parseP2pMemberList } from '../../member_list'
import { parseRoomColors } from '../../server_colors'
import { resolvedChoices } from '../../features/register'
import { parseRoomJoin } from '../../join_modes'
import { parseRoomPause } from '../../invite_rules'
import { filesExpired, parseFileKeep } from '../file_expiry'
import { bridgesIn, parseVisitors } from '../visitors'
import { roomFrames } from '../room_frames'
import {
  systemRow,
  placeholder,
  roleName,
  sortRoles,
  type MemberView,
  type CategoryView,
  type ChannelView,
  type SeparatorView,
  type ServerView,
} from './types'
import { SEPARATOR_LABEL_MAX } from '../../categories'
import { type Rt } from './rt'
import { waits } from './admission'
import { autoRows, withRunnerPosts } from './auto_rows'

// The read-only part of a room's runtime record a view reads.
export type RtView = Pick<
  Rt,
  | 'mods'
  | 'reached'
  | 'reapply'
  | 'joinWait'
  | 'conflict'
  | 'migrateDiff'
  | 'queue'
  | 'card'
  | 'roster'
>

// What else a server's view reads, from the facade, each when the view first needs it: our
// identity, who is online, members' names and contact state, who is trying to join (linked with
// us or redeeming a code with us), and the room's read-only, voice and sync state.
export interface ViewEnv {
  me: string
  online(): Set<string>
  // We appear offline in the room.
  hiding?(): boolean
  name(ik: string): string
  // The name they give themselves (`name` can be a nickname or our petname).
  profileName?(ik: string): string
  contact(ik: string): boolean
  trying(ik: string): boolean
  readOnly(): ServerView['readOnly']
  frozen(): boolean
  voice(): ServerView['voice']
  syncing(): boolean
  // A checkpoint shown while it is verified, or refuted (checkpoints.ts).
  checkpoint?(): ServerView['checkpoint']
  now(): number
  lim: Pick<Local, 'display' | 'server'>
}

const checkpointNote = (v: Verify | null): ServerView['checkpoint'] =>
  v === 'verifying'
    ? { kind: 'verifying' }
    : typeof v === 'object' && v
      ? { kind: 'mismatch', signer: v.mismatch.signer, dev: v.mismatch.dev }
      : null

export function view(cx: ServerCtx, room: string): ServerView | null {
  const r = cx.rooms.get(room)
  if (!r) return null
  return serverView(room, r, cx.sumOf(room), cx.rt(room), {
    me: cx.me,
    online: () => cx.gossip.online(room),
    hiding: () => cx.gossip.hiding(room),
    name: ik => cx.nameOf(ik, room),
    profileName: ik => cx.profileName(ik, room),
    contact: ik => cx.deps.node.contact(ik)?.state === 'mutual',
    trying: ik => cx.redeeming(room, ik) || cx.sync.linksOf(room).some(l => l.ik === ik),
    readOnly: () => cx.readOnly(room),
    frozen: () => cx.frozen(room),
    voice: () => cx.voice.channels(room),
    syncing: () => !!cx.sync.pullingState(room),
    checkpoint: () => checkpointNote(verifyState(cx, room)),
    now: () => cx.clock.now(),
    lim: cx.local,
  })
}

// The profile a member set for this server, as its mode and the resets of their profile show it
// at `at`, and whether a moderator's lock on their profile runs.
// The member's own name, when the list shows another.
const ownName = (env: ViewEnv, ik: string): Pick<MemberView, 'profileName'> => {
  const own = env.profileName?.(ik)
  return own && own !== env.name(ik) ? { profileName: own } : {}
}

const nickOf = (
  s: Summary,
  m: MemberSum,
  at: number
): Pick<MemberView, 'nick' | 'av' | 'pic' | 'bio' | 'bn' | 'profileLocked'> => {
  const { look, bio, banner } = shownRoomProfile(m, s.profiles, at, cleanName)
  // A picture set for this server shows; without one the picture of their identity does, unless
  // they chose an avatar kind for this server.
  const pic = look?.avatar_pic ?? (look?.avatar_kind ? undefined : identityPic(m.profile))
  const locked = roomLock(m.reset, Math.floor(at / 1000)).locked
  return {
    ...(locked ? { profileLocked: true as const } : {}),
    ...(look?.name ? { nick: look.name } : {}),
    ...(look?.avatar_kind
      ? { av: { kind: look.avatar_kind, ...(look.avatar_color ? { bg: look.avatar_color } : {}) } }
      : {}),
    ...(pic ? { pic } : {}),
    ...(bio ? { bio } : {}),
    ...(banner ? { bn: banner } : {}),
  }
}

// Both the active identity and a reading tab can resolve a signed role to its current name.
export function roleViews(
  s: Summary,
  lim: Local['server'],
  rank?: Rank,
  order = rolesOf(s),
  listed?: (ik: string) => boolean
): ServerView['roles'] {
  if (!order.length) return []
  const facts = chanFactsOf(s)
  const holders = new Map<string, number>()
  for (const [ik, m] of Object.entries(s.members)) {
    if (m.m !== 'join' || (listed && !listed(ik))) continue
    for (const id of m.roles) holders.set(id, (holders.get(id) ?? 0) + 1)
  }
  return order.map(r => ({
    id: r.id,
    name: roleName(r.name, lim),
    color: Number.isSafeInteger(r.color) && r.color! >= 0 && r.color! <= 0xffffff ? r.color! : null,
    pos: r.pos,
    icon: r.icon || null,
    hoist: r.hoist ?? true,
    mentionable: r.ment === true,
    ...(r.disappear_seconds ? { disappear_seconds: r.disappear_seconds } : {}),
    tint: r.tint ?? true,
    dpos: r.dpos ?? null,
    bits: r.bits,
    holders: holders.get(r.id) ?? 0,
    below: !!rank && above(tiered(rank), tiered(roleRank(s, r.id))),
    held: restricts(facts, r.id),
  }))
}

// What we may do about a member's admin, when we may do anything.
const adminActsIn = (s: Summary, me: string, m: { ik: string; m: Membership }) => {
  if (m.m !== 'join' || !adminRules(s.rules)) return {}
  const acts = adminActsOf(s, me, m.ik)
  return acts.appoint || acts.set || acts.revoke ? { adminActs: acts } : {}
}

// A server's view: a pure function of its room record, summary and runtime record.

export function serverView(
  room: string,
  r: RoomRecord,
  s: Summary,
  rt: RtView | null,
  env: ViewEnv
): ServerView {
  const online = env.online()
  const clock = env.now()
  const owners = s.owners
  const mine = memberOf(s, env.me)
  const meRank = mine?.rank
  const banner = membershipOf(s, env.me) === 'join' && can(s, env.me, P.Ban)
  const timer = membershipOf(s, env.me) === 'join' && can(s, env.me, P.TimeoutMembers)
  const inviter = membershipOf(s, env.me) === 'join' && can(s, env.me, P.Invite)
  const order = rolesOf(s)
  const at = new Map(order.map((r, i) => [r.id, i]))
  const listed = (ik: string) =>
    rt && rt.roster === undefined ? owners.includes(ik) : !waits(s, rt?.roster?.role ?? null, ik)
  const members: MemberView[] = membersOf(s)
    .filter(m => (m.m === 'join' && listed(m.ik)) || m.m === 'invite' || m.m === 'ban')
    // A batch can insert several members in key order, while individual deltas arrive in
    // admission order. Keep the same list on every device, including after a cold start.
    .sort(
      (a, b) =>
        (a.joinTs ?? Infinity) - (b.joinTs ?? Infinity) || (a.ik < b.ik ? -1 : a.ik > b.ik ? 1 : 0)
    )
    .map(m => ({
      ik: m.ik,
      m: m.m,
      name: env.name(m.ik),
      ...ownName(env, m.ik),
      ...nickOf(s, m, clock),
      ...(mayResetProfile(s, env.me, m.ik) ? { resetProfile: true as const } : {}),
      owner: owners.includes(m.ik),
      online: m.m === 'join' && online.has(m.ik),
      contact: env.contact(m.ik),
      below: !!meRank && above(tiered(meRank), tiered(m.rank as Rank)),
      // Waiting for a third member only while they are trying to join: linked with us, or
      // redeeming a code with us.
      waits: m.m === 'invite' && m.waits === true && env.trying(m.ik),
      myInvite: m.m === 'invite' && !!m.inviters?.length && m.inviters.every(x => x === env.me),
      unban:
        m.m === 'ban' &&
        banner &&
        !!meRank &&
        (!m.banRank || mayUnban(tiered(meRank), tiered(m.banRank))),
      ...(m.m === 'ban' && m.banUntil !== undefined
        ? {
            banUntil: m.banUntil,
            ...(m.banBy === env.me ? { banMine: true as const } : {}),
          }
        : {}),
      ...(m.m === 'ban' && m.banReason !== undefined
        ? { banReason: clip(m.banReason, env.lim.display.reason) }
        : {}),
      ...(m.m === 'join' && m.timeoutUntil !== undefined
        ? {
            timeoutUntil: m.timeoutUntil,
            ...(timer && m.timeoutReason !== undefined ? { timeoutReason: m.timeoutReason } : {}),
          }
        : {}),
      ...(m.m === 'join' && m.admin ? { admin: m.admin } : {}),
      ...adminActsIn(s, env.me, m),
      roles: m.m === 'join' ? sortRoles(m.roles, at) : [],
      top: m.m === 'join' ? topRoleOf(s, m.ik) : null,
      ...(m.m === 'join' && m.joinTs !== undefined ? { joinedAt: m.joinTs } : {}),
      ...(m.m === 'join' && inviter && m.codeId !== undefined
        ? {
            via: {
              id: m.codeId,
              label: clip(m.codeLabel ?? '', env.lim.display.label),
              ...((m.code ?? m.via) ? { by: m.code ?? m.via } : {}),
            },
          }
        : {}),
    }))
  const joined = members.filter(m => m.m === 'join')
  const n = nameOf(s, env.lim.display)
  const readOnly = env.readOnly()
  const me = readOnly ? null : membershipOf(s, env.me)
  return {
    id: room,
    textOnlyChannels: textOnlyRules(s.rules),
    ...(timedBans(s.rules) ? { timedBans: true as const } : {}),
    ...(timeouts(s.rules) ? { timeouts: true as const } : {}),
    ...(me === 'join' && can(s, env.me, searchBits(s.rules))
      ? { memberSearch: true as const }
      : {}),
    ...(me === 'join' && mine?.timeoutUntil !== undefined
      ? { timedOutUntil: mine.timeoutUntil }
      : {}),
    rules: rulesOf(s.rules),
    name: n?.name ?? r.name ?? 'P2P server',
    color: n?.color ?? null,
    about: p2pAbout(s.about, me === 'join' ? rt?.card : null),
    memberList: parseP2pMemberList(s.memberList),
    colors: parseRoomColors(s.colors),
    features: resolvedChoices(s.features) ?? {},
    join: parseRoomJoin(s.joinMode),
    pause: parseRoomPause(s.joins),
    fileKeep: parseFileKeep(s.files),
    hooks: roomHooks(s.hooks),
    outHooks: roomOutHooks(s.hooksOut),
    hooksManaged: me === 'join' && can(s, env.me, hookManagerBits(s.rules)),
    visitors: parseVisitors(s.visitors),
    bridgesIn: bridgesIn(parseVisitors(s.visitors), s.members),
    frames: roomFrames(s.frames),
    me,
    joining: !!r.joining,
    owner: s.creator,
    ...(s.born === undefined ? {} : { createdAt: Math.floor(s.born / 1000) }),
    owners,
    perms: me === 'join' ? permsOf(s, env.me) : 0,
    rank: meRank ?? [-Infinity, ''],
    history: historyOf(s),
    profiles: s.profiles ?? 'all',
    changeProfile: mayChangeProfile(s, env.me),
    profile: r.profile ?? {},
    profileLock: roomLock(memberOf(s, env.me)?.reset, Math.floor(clock / 1000)),
    store: storeRegister(s.store),
    system: systemOf(s, env.lim.display),
    systemPick: systemPick(s, env.lim.display),
    channels: readOnly ? [] : channelViews(s, env.me, me, env.lim.display, clock),
    categories: readOnly ? [] : categoryViews(s, env.lim.display),
    separators: readOnly ? [] : separatorViews(s),
    roles: readOnly
      ? []
      : roleViews(s, env.lim.server, me === 'join' ? meRank : undefined, order, listed),
    myRoles: me === 'join' ? (mine?.roles ?? []) : [],
    everyone: s.everyone,
    members: readOnly ? [] : members,
    online: joined.filter(m => m.online).length,
    ...(env.hiding?.() ? { hiding: true as const } : {}),
    joined: joined.length,
    chans: r.chans ?? {},
    seq: r.lastSeq,
    gap: r.missing.length > 0 || (rt?.queue.pending() ?? 0) > 0,
    full: r.full,
    readOnly,
    voice: env.frozen() || me !== 'join' ? {} : env.voice(),
    mods: (rt?.mods ?? []).map(x => ({ id: x.id, act: x.act, who: x.who })),
    reached: (rt?.reached ?? []).map(x => ({ by: x.by, lost: [...x.lost] })),
    reapply: readOnly ? [] : (rt?.reapply ?? []),
    joinWait: rt?.joinWait ?? null,
    conflict: rt?.conflict ?? false,
    syncing: env.syncing() ? s.count : null,
    checkpoint: env.checkpoint?.() ?? null,
    upgraded: s.upgraded,
    disputed: (s.upgrades?.length ?? 0) > 1,
    next: r.next ?? null,
    prev: r.prev ?? null,
    carry:
      r.carry && r.carry.state !== 'done'
        ? { state: r.carry.state, why: r.carry.why ?? null }
        : null,
    migrateDiff: rt?.migrateDiff ?? null,
  }
}

// The channels we may view, with what we may do there at `now` (ms): while a timeout of ours
// runs, what it keeps.
export function channelViews(
  s: Summary,
  myIk: string,
  me: Membership | null,
  lim: Pick<Local['display'], 'name' | 'topic'>,
  now = 0
): ChannelView[] {
  const F = chanFactsOf(s)
  const timedOut = (s.members[myIk]?.timeoutUntil ?? -Infinity) > now
  const out: ChannelView[] = []
  for (const c of channelsOf(s, lim)) {
    const p = channelPermsOf(s, myIk, c.id, F)
    if (!(p & P.ViewChannel)) continue
    const placed = s.chcats?.[c.id]
    const cat = placed?.cat && s.categories?.[placed.cat] ? placed.cat : null
    out.push({
      ...c,
      ...(c.kind === 'forum' ? { forum: forumAccess(s, myIk, c.id, now, F) } : {}),
      features: resolvedChoices(s.channelFeatures?.[c.id]) ?? {},
      announcement: s.annc?.[c.id]?.on === true,
      autoPublish: s.annc?.[c.id]?.on === true && s.annc[c.id].auto === true,
      memberPosts: s.intake?.[c.id]?.members !== false,
      followsMax:
        typeof s.intake?.[c.id]?.max === 'number' ? Number(s.intake[c.id].max) : undefined,
      deliverers: s.intake?.[c.id]?.by === 'managers' ? 'managers' : 'any',
      send: me === 'join' && (p & P.SendMessages) !== 0,
      exempt: skipsSlowMode(F, myIk, c.id),
      perms: channelMaskOf(s, myIk, c.id, F, timedOut),
      over: s.overwrites?.[c.id] ?? {},
      everyoneSees: everyoneSees(F, c.id),
      cat,
      sync: cat !== null && placed?.sync === true,
    })
  }
  return out
}

// The live categories, by place then id, with names cut to the display limit.
export function categoryViews(s: Summary, lim: Pick<Local['display'], 'name'>): CategoryView[] {
  return Object.entries(s.categories ?? {})
    .map(([id, c]) => ({
      id,
      name: Array.from(c.name).slice(0, lim.name).join(''),
      pos: c.pos,
      style: c.style ?? 'default',
      over: s.overwrites?.[id] ?? {},
    }))
    .sort((a, b) => a.pos - b.pos || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
}

// The live separators, by place then id, with labels cut to the label limit and a category
// that is gone read as none.
export function separatorViews(s: Summary): SeparatorView[] {
  return Object.entries(s.separators ?? {})
    .map(([id, p]) => ({
      id,
      label: Array.from(p.label).slice(0, SEPARATOR_LABEL_MAX).join(''),
      style: p.style ?? 'dots',
      cat: p.cat && s.categories?.[p.cat] ? p.cat : null,
      pos: p.pos,
    }))
    .sort((a, b) => a.pos - b.pos || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
}

// Whether we may view `ch`.
export function canViewCh(cx: ServerCtx, room: string, ch: string) {
  const s = cx.sumOf(room)
  return (channelPermsOf(s, cx.me, ch) & P.ViewChannel) !== 0
}

// Read the same decisions used by rows(), without marking anything viewed, requesting
// evicted bodies, or looking up embeds. Batch by room, even when counting a full inbox.
export async function inboxDisplay(cx: ServerCtx, pings: readonly PingRec[]): Promise<PingDisplay> {
  const rooms = new Map<string, PingRec[]>()
  for (const p of pings) {
    if (p.ch === null) continue
    const group = rooms.get(p.room) ?? []
    group.push(p)
    rooms.set(p.room, group)
  }
  const display = new Map<PingRec, { edit: string | null; automated: boolean }>()
  for (const [room, items] of rooms) {
    const live = () =>
      cx.rooms.has(room) && !cx.frozen(room) && membershipOf(cx.sumOf(room), cx.me) === 'join'
    if (!live()) continue
    const target = (p: PingRec) => (p.kind === 'reaction' ? p.target : p.id)
    const ids = [
      ...new Set(
        items.flatMap(p => {
          const id = target(p)
          return id && p.ch && canViewCh(cx, room, p.ch) ? [id] : []
        })
      ),
    ]
    if (!ids.length) continue
    const shown = await cx.host.display(room, ids)
    if (!live()) continue
    const byId = new Map(ids.map((id, i) => [id, shown[i]]))
    for (const p of items) {
      const id = target(p)
      if (!id || !p.ch || !canViewCh(cx, room, p.ch)) continue
      const sh = byId.get(id)
      if (!sh || sh.hidden || sh.follow) continue
      if (
        p.kind === 'reaction' &&
        !sh.reactions.some(r => r.id === p.id && r.a === p.actor && r.key === p.emoji)
      )
        continue
      display.set(p, { edit: sh.edit, automated: !!sh.hook || !!sh.guest })
    }
  }
  return display
}

export function online(cx: ServerCtx, room: string) {
  return cx.sync.online(room)
}

export function pulling(cx: ServerCtx, room: string) {
  return cx.sync.pulling(room)
}

// Messages of a channel, oldest first, with join, leave and storage lines in the system channel
// (the page bounds as in dm.ts loadMessages).
export async function loadChannel(
  cx: ServerCtx,
  room: string,
  ch: string,
  opts: PageOpts & { keep?: (r: EventRecord) => boolean } = {}
): Promise<{ messages: P2pMessage[]; more: boolean }> {
  const limit = opts.limit ?? 100
  if (cx.readOnly(room)) return { messages: [], more: false }
  if (!opts.keep && !canViewCh(cx, room, ch)) return { messages: [], more: false }
  // A transferred copy shows only its archive, opened by itself too.
  if (!opts.keep && cx.sumOf(room).upgraded) {
    const keep = await archiveKeep(cx, room, cx.rooms.get(room)?.next)
    if (keep) opts = { ...opts, keep }
  }
  const up = opts.newer === true
  const range = IDBKeyRange.bound(
    [room, ch, opts.after ?? opts.from ?? ''],
    [room, ch, opts.before ?? '￿'],
    !!opts.after,
    !!opts.before
  )
  const recs: EventRecord[] = []
  const pins: EventRecord[] = []
  const store = cx.db.transaction('events').store
  const roots = new Map<string, Promise<EventRecord | undefined>>()
  const get = (id: string) => {
    let r = roots.get(id)
    if (!r) roots.set(id, (r = store.get(id)))
    return r
  }
  let cursor = await store.index('room_chan_sort').openCursor(range, up ? 'next' : 'prev')
  while (cursor && recs.length < limit + 1) {
    const r = cursor.value
    // Thread replies show in their thread only; an archive only what `keep` keeps,
    // without its pin lines.
    if (
      !expired(r, cx.clock.now()) &&
      (r.type === 'msg' || r.type === 'fcopy') &&
      !(await cx.rootOf(r, get)) &&
      (!opts.keep || opts.keep(r))
    )
      recs.push(r)
    else if (r.type === 'pin' && !opts.keep) pins.push(r)
    cursor = await cursor.continue()
  }
  const more = recs.length > limit
  const page = up ? recs.slice(0, limit) : recs.slice(0, limit).reverse()
  const list = await withReplies(cx, room, ch, await rows(cx, room, page))
  const lo = more && !up ? page[0]?.sortKey : (opts.after ?? opts.from)
  const hi = more && up ? recs[limit].sortKey : opts.before
  const pinned = await pinRows(
    cx,
    room,
    pins.filter(p => (lo === undefined || p.sortKey > lo) && (hi === undefined || p.sortKey < hi))
  )
  list.push(...pinned)
  const sys = systemOf(cx.sumOf(room), cx.local.display)
  // An archive brings no system lines of the old copy.
  if (sys.ch === ch && !opts.keep) list.push(...(await systemRows(cx, room, lo, hi, sys)))
  if (!opts.keep) list.push(...(await autoRows(cx, room, ch, lo, hi).catch(() => [])))
  list.sort((a, b) => (a.sortKey < b.sortKey ? -1 : a.sortKey > b.sortKey ? 1 : 0))
  // A new copy shows the old copy's messages of the same channel above its own, as
  // they are there (read-only).
  const prev = cx.rooms.get(room)?.prev
  const keep = prev && cx.rooms.has(prev) ? await archiveKeep(cx, prev, room) : null
  if (prev && keep && !up && !more && !opts.after && page.length < limit) {
    const before = page[0]?.sortKey ?? opts.before
    const old = await cx.loadChannel(prev, ch, { before, limit: limit - page.length, keep })
    return {
      messages: [...old.messages.map(m => ({ ...m, archived: true })), ...list],
      more: old.more,
    }
  }
  return { messages: list, more }
}

// What an old copy shows after its transfer: each device's messages up to
// its last one at the transfer, by what the new owner carried over or, at the latest, what we
// held when we heard of the upgrade (the new owner's holdings are partial: history, backfill
// horizon, channels it can't view), and nothing by someone banned in the new copy. Null before
// either is known.
export async function archiveKeep(cx: ServerCtx, old: string, next?: string) {
  const local = cx.rooms.get(old)?.archive
  const migrated = next ? await transferOps.migratedOf(cx, next) : null
  if (!local && !migrated) return null
  const s = next ? cx.sumOf(next) : null
  const mark = (m: Record<string, number> | undefined, dev: string) =>
    m && Object.hasOwn(m, dev) ? m[dev] : -1
  return (r: EventRecord) =>
    r.dev !== undefined &&
    r.dseq !== undefined &&
    r.dseq <= Math.max(mark(migrated?.marks, r.dev), mark(local, r.dev)) &&
    (!s || membershipOf(s, r.sender) !== 'ban')
}

// Each device's last message we hold in a copy, when we first hear it was transferred: what
// comes later at positions from before the upgrade never shows.
export async function markArchive(cx: ServerCtx, room: string) {
  const archive = Object.create(null) as Record<string, number>
  const range = IDBKeyRange.bound([room, -Infinity], [room, Infinity])
  const tx = cx.db.transaction('events')
  for (
    let cur = await tx.store.index('room_seq').openCursor(range);
    cur;
    cur = await cur.continue()
  ) {
    const r = cur.value
    if (r.layer === 'c' && r.dev && r.dseq !== undefined)
      archive[r.dev] = Math.max(Object.hasOwn(archive, r.dev) ? archive[r.dev] : -1, r.dseq)
  }
  await tx.done.catch(() => {})
  await cx.updateRoom(room, cur => (cur.archive ? cur : { ...cur, archive }))
}

async function inMyHistory(cx: ServerCtx, room: string, ids: string[]) {
  return ids.length && historyFor(cx.sumOf(room), cx.me) === 'joined'
    ? cx.host.history(room, cx.me, ids)
    : ids.map(() => true)
}

// Only hydrate reactions that the evaluator accepted for one of these visible lines.
// Recheck history for retained events after leaving and rejoining.
async function withLineReactions(
  cx: ServerCtx,
  room: string,
  rows: P2pMessage[],
  events: EventRecord[],
  shown: (Shown | null)[]
) {
  const visible = new Set(rows.map(row => row.id))
  const ids = events.flatMap((r, i) =>
    visible.has(r.id) ? (shown[i]?.reactions.map(v => v.id) ?? []) : []
  )
  if (!ids.length) return rows
  const marks = await getEvents(cx.db, room, ids)
  const mine = await inMyHistory(
    cx,
    room,
    marks.map(m => m.id)
  )
  const grouped = new Map<string, EventRecord[]>()
  marks.forEach((mark, i) => {
    if (!mine[i] || !mark.target || !visible.has(mark.target)) return
    const list = grouped.get(mark.target)
    if (list) list.push(mark)
    else grouped.set(mark.target, [mark])
  })
  for (const row of rows) row.reactions = reactionsOf(grouped.get(row.id) ?? [], cx.me)
  return rows
}

// "{name} pinned a message to this channel.": a pin that shows, by someone with Manage messages
// where it was posted, of a top-level message (a link to it while it shows).
export async function pinRows(cx: ServerCtx, room: string, pins: EventRecord[]) {
  const on = pins.filter(p => (serverWire(p).c as { on?: unknown } | null)?.on === true)
  if (!on.length) return []
  const ids = on.map(p => p.id)
  const shown = await cx.host.display(room, ids)
  const mine = await inMyHistory(cx, room, ids)
  const ok = on.filter((_p, i) => mine[i] && !shown[i]?.hidden && shown[i]?.pins === true)
  const targets = await getEvents(
    cx.db,
    room,
    ok.flatMap(p => (p.target ? [p.target] : []))
  )
  const byId = new Map(targets.map(t => [t.id, t]))
  const top = new Set<string>()
  for (const t of targets) if (!(await cx.rootOf(t))) top.add(t.id)
  const live = targets.filter(t => t.type === 'msg' && top.has(t.id) && !t.redacted)
  const vis = await cx.host.display(
    room,
    live.map(t => t.id)
  )
  const showing = new Set(live.filter((_t, i) => vis[i] && !vis[i]?.hidden).map(t => t.id))
  const out: P2pMessage[] = []
  for (const p of ok) {
    const t = p.target ? byId.get(p.target) : undefined
    if (expired(p, cx.clock.now()) || (t && expired(t, cx.clock.now()))) continue
    if (t && (t.type !== 'msg' || !top.has(t.id) || t.chan !== p.chan)) continue
    out.push({
      ...systemRow(p, p.sender),
      ...deadlineOf(p),
      system: {
        kind: 'pin',
        ik: p.sender,
        target: t && showing.has(t.id) ? t.id : null,
      },
    })
  }
  return withLineReactions(cx, room, out, on, shown)
}

// Top-level rows of channel `ch` with their thread's reply count and last reply time (replies
// in the same channel that show).
export async function withReplies(cx: ServerCtx, room: string, ch: string, rows: P2pMessage[]) {
  const roots = rows.filter(m => !m.thread && !m.noThread && !m.system)
  if (!roots.length) return rows
  const ix = cx.db.transaction('events').store.index('room_thread_sort')
  const lists = await Promise.all(
    roots.map(m => ix.getAll(IDBKeyRange.bound([room, m.id, ''], [room, m.id, '￿'])))
  )
  const replies = new Map<string, EventRecord[]>()
  roots.forEach((m, i) => {
    if (lists[i].length) replies.set(m.id, lists[i])
  })
  if (!replies.size) return rows
  const all = [...replies.values()].flat().filter(r => r.type === 'msg' && r.chan === ch)
  const shown = await cx.host.display(
    room,
    all.map(r => r.id),
    cx.me
  )
  const vis = new Set(all.filter((_r, i) => shown[i] && !shown[i]?.hidden).map(r => r.id))
  return rows.map(m => {
    const list = replies
      .get(m.id)
      ?.filter(r => vis.has(r.id) && !r.redacted && !expired(r, cx.clock.now()))
    if (!list?.length) return m
    return { ...m, replies: list.length, lastReply: list[list.length - 1].effTs }
  })
}

// A thread: its root and replies, oldest first, `limit` at most before `before`.
export async function loadThread(
  cx: ServerCtx,
  room: string,
  root: string,
  opts: { before?: string; after?: string; limit?: number } = {}
) {
  const limit = opts.limit ?? 100
  const r = await cx.db.get('events', root)
  if (cx.readOnly(room) || !r || r.room !== room || r.type !== 'msg' || !r.chan) return null
  if (expired(r, cx.clock.now()) || !canViewCh(cx, room, r.chan) || (await cx.rootOf(r)))
    return null
  const range = IDBKeyRange.bound(
    [room, root, opts.after ?? ''],
    [room, root, opts.before ?? '￿'],
    !!opts.after,
    !!opts.before
  )
  // A transferred copy: its archive only.
  const keep = cx.sumOf(room).upgraded
    ? await archiveKeep(cx, room, cx.rooms.get(room)?.next)
    : null
  if (keep && !keep(r)) return null
  const recs: EventRecord[] = []
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_thread_sort')
    .openCursor(range, 'prev')
  while (cursor && recs.length < limit + 1) {
    const x = cursor.value
    if (x.type === 'msg' && x.chan === r.chan && !expired(x, cx.clock.now()) && (!keep || keep(x)))
      recs.push(x)
    cursor = await cursor.continue()
  }
  const more = recs.length > limit
  const page = recs.slice(0, limit).reverse()
  const [head] = await withReplies(cx, room, r.chan, await rows(cx, room, [r]))
  return { root: head ?? null, ch: r.chan, messages: await rows(cx, room, page), more }
}

// Every thread of channel `ch` that shows here: its root (with its replies) and the sort key of
// its newest reply.
export async function listThreads(cx: ServerCtx, room: string, ch: string) {
  if (cx.readOnly(room) || !canViewCh(cx, room, ch)) return []
  const keep = cx.sumOf(room).upgraded
    ? await archiveKeep(cx, room, cx.rooms.get(room)?.next)
    : null
  const recs = await cx.db.getAllFromIndex(
    'events',
    'room_thread_sort',
    IDBKeyRange.bound([room, ''], [room, '\uffff'])
  )
  const replies = recs.filter(
    r => r.type === 'msg' && r.chan === ch && !r.redacted && r.thread && (!keep || keep(r))
  )
  // Ordered by the newest reply that shows, like the "Last reply" a row shows.
  const shown = await cx.host.display(
    room,
    replies.map(r => r.id)
  )
  const last = new Map<string, string>()
  replies.forEach((r, i) => {
    const sh = shown[i]
    if (
      !expired(r, cx.clock.now()) &&
      sh &&
      !sh.hidden &&
      r.thread &&
      (last.get(r.thread) ?? '') < r.sortKey
    )
      last.set(r.thread, r.sortKey)
  })
  const roots: EventRecord[] = []
  for (const id of last.keys()) {
    const r = await cx.db.get('events', id)
    if (
      r &&
      r.room === room &&
      r.type === 'msg' &&
      r.chan === ch &&
      !r.thread &&
      (!keep || keep(r))
    )
      roots.push(r)
  }
  const list = await withReplies(cx, room, ch, await rows(cx, room, roots))
  return list.flatMap(m =>
    m.replies && !m.removed && !m.system ? [{ root: m, last: last.get(m.id) ?? '' }] : []
  )
}

// A thread around one of its replies, for jumping to it.
export async function loadThreadAround(cx: ServerCtx, room: string, root: string, id: string) {
  const r = await cx.db.get('events', id)
  if (!r || r.room !== room || (await cx.rootOf(r)) !== root) return null
  const older = await cx.loadThread(room, root, {
    before: r.sortKey,
    limit: cx.local.server.threadBefore,
  })
  const newer = await cx.loadThread(room, root, {
    after: r.sortKey,
    limit: cx.local.server.threadAfter,
  })
  if (!older || !newer) return null
  const self = await rows(cx, room, [r])
  return { ...older, messages: [...older.messages, ...self, ...newer.messages] }
}

// The `store` writes that count and changed the switch, up to `hi`: a write that asks for the
// earlier messages again while it is on shows no line.
async function storeChanges(cx: ServerCtx, room: string, hi: string | undefined) {
  const all = await cx.db.getAllFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, 'store', ''], [room, 'store', hi ?? '￿'], false, !!hi)
  )
  const shown = all.length
    ? await cx.host.display(
        room,
        all.map(r => r.id)
      )
    : []
  const changed = new Set<string>()
  let on = false
  all.forEach((rec, i) => {
    const c = serverWire(rec).c
    if (!shown[i]?.store || typeof c?.on !== 'boolean') return
    if (c.on !== on) changed.add(rec.id)
    on = c.on
  })
  return changed
}

// System lines from ACL events in a sort key range: the genesis (its creator) and a live join, an
// effective leave, kick or ban, as the server's settings ask; and every `store` write that counts
// and changed the switch.
export async function systemRows(
  cx: ServerCtx,
  room: string,
  lo: string | undefined,
  hi: string | undefined,
  sys: SystemContent
) {
  const kinds = [
    ...(sys.join ? ['genesis', 'join'] : []),
    ...(sys.leave ? ['leave', 'kick', 'ban'] : []),
    'store',
  ]
  const recs: EventRecord[] = []
  for (const t of kinds)
    recs.push(
      ...(await cx.db.getAllFromIndex(
        'events',
        'room_type_sort',
        IDBKeyRange.bound([room, t, lo ?? ''], [room, t, hi ?? '￿'], !!lo, !!hi)
      ))
    )
  return sharedLines(cx, room, recs, sys, hi)
}

async function sharedLines(
  cx: ServerCtx,
  room: string,
  recs: EventRecord[],
  sys: SystemContent,
  hi?: string
) {
  if (!recs.length) return []
  const ids = recs.map(r => r.id)
  const shown = await cx.host.display(room, ids)
  const mine = await inMyHistory(cx, room, ids)
  const changed = recs.some(r => r.type === 'store')
    ? await storeChanges(cx, room, hi)
    : new Set<string>()
  const out: P2pMessage[] = []
  recs.forEach((rec, i) => {
    const kind = systemLine(rec.type, sys)
    if (!kind || rec.layer !== 'a' || !shown[i] || shown[i]?.hidden || !mine[i]) return
    const c = serverWire(rec).c
    if (kind === 'storage') {
      if (shown[i]?.store && typeof c?.on === 'boolean' && changed.has(rec.id))
        out.push({
          ...systemRow(rec, rec.sender),
          system: { kind: 'storage', ik: rec.sender, on: c.on },
        })
      return
    }
    const ik = rec.type === 'kick' || rec.type === 'ban' ? (c?.to as string) : rec.sender
    if (typeof ik !== 'string') return
    out.push({
      ...systemRow(rec, ik),
      system: { kind, ik },
    })
  })
  return withLineReactions(cx, room, out, recs, shown)
}

// Resolve a reaction through the same projection that produced its row. No other message
// action accepts an ACL event or a pin as its target.
export async function reactionTarget(cx: ServerCtx, room: string, id: string, expected?: string) {
  const rec = await cx.db.get('events', id)
  if (!rec || rec.room !== room || rec.redacted || rec.unreadable || rec.purged) return
  const sum = cx.sumOf(room)
  if (membershipOf(sum, cx.me) !== 'join' || sum.upgraded || cx.readOnly(room)) return
  const sys = rec.layer === 'a' ? systemOf(sum, cx.local.display) : null
  const ch = sys ? sys.ch : rec.chan
  if (!ch || (expected !== undefined && ch !== expected) || !canViewCh(cx, room, ch)) return
  if (sys) {
    if (!systemLine(rec.type, sys)) return
    const [line] = await sharedLines(cx, room, [rec], sys)
    return line && { ch, row: line }
  }
  if (rec.layer !== 'c') return
  if (rec.type === 'pin') {
    const [line] = await pinRows(cx, room, [rec])
    return line && { ch, row: line }
  }
  if (rec.type !== 'msg' && rec.type !== 'fcopy') return
  if (!(await inMyHistory(cx, room, [id]))[0]) return
  const [row] = await rows(cx, room, [rec])
  if (row && sharedReactionTarget(row)) return { ch, row }
}

const deadlineOf = (r: EventRecord) =>
  r.disappearAt === undefined ? {} : { expiresAt: Math.floor(r.disappearAt / 1000) }

// Message rows: what shows, with its last edit, its reactions and its pin.
export async function rows(cx: ServerCtx, room: string, recs: EventRecord[]) {
  if (!recs.length) return []
  const rules = cx.sumOf(room).rules
  const sealOf = (r: EventRecord) => {
    const seal = sealState(r, rules, cx.clock.now(), cx.local.server.sealWaitMs)
    return seal ? { seal } : {}
  }
  const box = new Map<string, OutboxRecord>(
    (await cx.db.getAllFromIndex('outbox', 'room', room)).map(o => [o.id, o])
  )
  const shown = await cx.host.display(
    room,
    recs.map(r => r.id),
    cx.me
  )
  const out: P2pMessage[] = []
  const viewed: string[] = []
  const facts = chanFactsOf(cx.sumOf(room))
  const replies = new Map<string, Shown | null>()
  const roots = new Map<string, Promise<EventRecord | undefined>>()
  const getRoot = (id: string) => {
    let x = roots.get(id)
    if (!x) roots.set(id, (x = cx.db.get('events', id)))
    return x
  }
  const cards = async (r: EventRecord, c: MsgContent, edit: EventRecord | undefined, sh: Shown) => {
    // A wiki contributor signs text only. Never let other fields travel with the OP's authority.
    if (sh.forum?.post?.wikiEdit) {
      if (
        edit?.type !== 'wedit' ||
        edit.room !== room ||
        edit.chan !== r.chan ||
        edit.target !== r.id ||
        edit.purged ||
        edit.redacted ||
        edit.unreadable
      )
        return { body: '' }
      const body = serverWire(edit).c?.body
      return { body: typeof body === 'string' ? body : '' }
    }
    const mayEmbed = !c.fwd && !!r.chan && embedsShow(facts, r.sender, r.chan)
    const ec = edit ? serverWire(edit).c : null
    const earlier = mayEmbed && sh.cardEdit ? await cx.db.get('events', sh.cardEdit) : undefined
    return visibleCards(
      edit ? String(ec?.body ?? '') : c.body,
      mayEmbed ? c : null,
      mayEmbed ? (earlier ? serverWire(earlier).c : ec) : null,
      new Set(sh.removedCards),
      !!c.att?.length
    )
  }
  // The link previews a message carries show under the same rule as its rich embeds, for the
  // text that shows: an edit's own previews stand in for the message's.
  const previews = (r: EventRecord, c: MsgContent, edit: EventRecord | undefined, sh: Shown) => {
    if (
      r.disappearAt !== undefined ||
      sh.forum?.post?.wikiEdit ||
      c.fwd ||
      !r.chan ||
      sh.previewChoice?.hidden ||
      !embedsShow(facts, r.sender, r.chan)
    )
      return []
    const ec = edit ? serverWire(edit).c : null
    return shownPreviews(
      edit ? String(ec?.body ?? '') : c.body,
      ec && Object.hasOwn(ec, 'prev') ? ec.prev : c.prev
    )
  }
  for (let i = 0; i < recs.length; i++) {
    const r = recs[i]
    if (expired(r, cx.clock.now())) continue
    const sh = shown[i]
    const thread = await cx.rootOf(r, getRoot)
    const c = serverWire(r).c as MsgContent | null
    // Shows, but its body was purged or evicted here: until a peer sends it back;
    // an evicted one is asked for now that it is viewed.
    if (sh && !sh.hidden && r.purged) {
      if (r.evicted) viewed.push(r.id)
      out.push({
        ...placeholder(r),
        ...deadlineOf(r),
        unavailable: true,
        thread,
        ...(r.thread && !thread ? { noThread: true as const } : {}),
      })
      continue
    }
    // Stored sealed and it didn't open here: it keeps its place, without its text, unless what
    // was decided about it hides it.
    if (r.unreadable && r.type === 'msg' && !r.redacted && !sh?.hidden) {
      out.push({ ...placeholder(r), ...deadlineOf(r), unavailable: true, unreadable: true, thread })
      continue
    }
    // Sent by a member around the time they were removed, and after it: a line
    // in its place says so.
    if (sh?.hidden?.why === 'removed' && r.type === 'msg') {
      // One line for a run of them by the same member.
      const last = out[out.length - 1]
      if (!(last?.removed && last.sender === r.sender))
        out.push({ ...placeholder(r), ...deadlineOf(r), removed: true, thread })
      continue
    }
    // Ours, sent too soon after our last one (two devices, one offline): we see why it's gone.
    if (sh?.hidden?.why === 'slow' && r.type === 'msg' && r.sender === cx.me) {
      out.push({ ...placeholder(r), ...deadlineOf(r), slowHidden: true, thread })
      continue
    }
    // Not decided here yet (our own message on its way in), or hidden.
    if (!sh || sh.hidden || !c || r.redacted) continue
    if (r.type === 'fcopy') {
      const label = sh.follow
      if (!label) continue
      const edit = label.edit ? await cx.db.get('events', label.edit) : undefined
      const editContent = edit ? serverWire(edit).c?.e : null
      const inner =
        editContent && typeof editContent === 'object' && 'c' in editContent ? editContent.c : null
      const body =
        inner && typeof inner === 'object' && 'body' in inner && typeof inner.body === 'string'
          ? inner.body
          : c.body
      const reacts = await getEvents(
        cx.db,
        room,
        sh.reactions.map(v => v.id)
      )
      out.push({
        ...placeholder(r),
        ...deadlineOf(r),
        sender: label.author,
        body,
        att: c.att ?? [],
        follow: label,
        edited: edit?.effTs ?? null,
        reactions: reactionsOf(reacts, cx.me),
        late: isLate(label.published, r.receivedAt),
      })
      continue
    }
    const edit = sh.edit && !c.fwd ? await cx.db.get('events', sh.edit) : undefined
    const alt =
      sh.altEdit && !c.fwd
        ? await cx.db.get('events', sh.altEdit)
        : sh.forum?.post?.wikiEdit
          ? undefined
          : edit
    const reacts = (await getEvents(
      cx.db,
      room,
      sh.reactions.map(x => x.id)
    )) as EventRecord[]
    const pin = sh.pin ? await cx.db.get('events', sh.pin.id) : undefined
    let reply: P2pMessage['reply'] = null
    if (c.reply) {
      const t = await cx.db.get('events', c.reply)
      let ts = replies.get(c.reply)
      if (ts === undefined && t && t.room === room) {
        ts = (await cx.host.display(room, [t.id], cx.me))[0]
        replies.set(c.reply, ts)
      }
      const tc = t && t.room === room ? (serverWire(t).c as MsgContent | null) : null
      reply = {
        id: c.reply,
        sender: t?.room === room && t.disappearAt === undefined ? t.sender : null,
        body: null,
        ...(replyPings(c) ? {} : { quiet: true as const }),
      }
      if (
        t &&
        (!FORUMS_ENABLED || t.chan === r.chan) &&
        tc &&
        !t.redacted &&
        ts &&
        !ts.hidden &&
        t.disappearAt === undefined
      ) {
        const tedit = !tc.fwd && ts.edit ? await cx.db.get('events', ts.edit) : undefined
        reply.body = (await cards(t, tc, tedit, ts)).body
      }
    }
    const poll =
      c.poll && !c.fwd
        ? peerPoll(
            r,
            sh.pollEffects ? await getEvents(cx.db, room, sh.pollEffects) : [],
            cx.me,
            cx.clock.now()
          )
        : undefined
    const bodyEdit = poll ? undefined : edit
    if (poll?.missing.length) viewed.push(...poll.missing)
    const prev = previews(r, c, bodyEdit, sh)
    const o = box.get(r.id)
    const pending = r.sender === cx.me && !!o && o.deliveredTo.length === 0
    const groups =
      !c.fwd && !r.thread && !thread && (sh.groups || sh.everyone)
        ? shownGroups(c.body, sh.groups, c.everyone === true && sh.everyone)
        : null
    out.push({
      id: r.id,
      ...deadlineOf(r),
      ...(sh.forum ? { forum: sh.forum } : {}),
      ...(poll ? { poll } : {}),
      ...(sh.hook && !c.fwd ? { hook: sh.hook } : {}),
      ...(sh.guest && !c.fwd ? { guest: sh.guest } : {}),
      sender: r.sender,
      ts: r.effTs,
      sentTs: serverWire(r).ev.ts,
      sortKey: r.sortKey,
      seq: r.seq,
      ...(await cards(r, c, bodyEdit, sh)),
      ...(prev.length ? { prev } : {}),
      ...(sh.previewChoice
        ? { embedsHidden: sh.previewChoice.hidden, previewChange: sh.previewChoice.id }
        : {}),
      reply,
      mentions: c.fwd ? [] : (c.mentions ?? []),
      fwd: c.fwd ?? null,
      att: withAlts(c.att ?? [], alt ? serverWire(alt).c : null),
      ...(filesExpired(parseFileKeep(cx.sumOf(room).files), r.effTs, cx.clock.now())
        ? { filesExpired: true }
        : {}),
      edited:
        bodyEdit && alt
          ? Math.max(bodyEdit.effTs, alt.effTs)
          : (bodyEdit?.effTs ?? alt?.effTs ?? null),
      reactions: reactionsOf(reacts, cx.me),
      ...(r.disappearAt === undefined && sh.publication?.publishedAt != null && !thread
        ? { publishedAt: sh.publication.publishedAt }
        : {}),
      ...(r.disappearAt === undefined && sh.publication?.event && !thread
        ? { publicationEvent: sh.publication.event }
        : {}),
      pinned: sh.pin?.on && pin && !thread ? pin.effTs : null,
      late: r.sender !== cx.me && isLate(r.effTs, r.receivedAt),
      pending,
      ...sealOf(r),
      failed: pending && !!o?.failed,
      call: null,
      everyone: groups?.everyone ?? false,
      ...(groups ? { group_mentions: groupRows(groups) } : {}),
      thread,
      ...(r.thread && !thread ? { noThread: true as const } : {}),
    })
  }
  const shownRows = await withRunnerPosts(cx, room, recs, out).catch(() => out)
  if (viewed.length) {
    const rt = cx.ensureRt(room)
    const fresh = viewed.filter(id => !rt.viewed.has(id))
    for (const id of fresh) rt.viewed.add(id)
    while (rt.viewed.size > cx.local.server.viewedMax)
      rt.viewed.delete(rt.viewed.values().next().value as string)
    if (fresh.length) cx.sync.fetch(room, fresh)
  }
  return shownRows.filter(m => m.expiresAt === undefined || m.expiresAt * 1000 > cx.clock.now())
}

export async function loadAround(cx: ServerCtx, room: string, ch: string, id: string) {
  const r = await cx.db.get('events', id)
  if (!r || r.room !== room || r.chan !== ch || (await cx.rootOf(r))) return null
  if (!canViewCh(cx, room, ch)) return null
  // A transferred copy shows only its archive, at a jump too.
  if (cx.sumOf(room).upgraded) {
    const keep = await archiveKeep(cx, room, cx.rooms.get(room)?.next)
    if (keep && !keep(r)) return null
  }
  return around(
    r.sortKey,
    async () => withReplies(cx, room, ch, await rows(cx, room, [r])),
    o => cx.loadChannel(room, ch, o),
    cx.local.misc
  )
}

// Pinned messages of a channel, newest pin first (the latest visible pin by someone
// with Manage messages in its admission state decides).
export async function loadPins(cx: ServerCtx, room: string, ch: string) {
  if (!canViewCh(cx, room, ch)) return []
  const seen = new Set<string>()
  const targets: string[] = []
  let steps = 0
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(IDBKeyRange.bound([room, 'pin', ''], [room, 'pin', '￿']), 'prev')
  while (cursor && steps < cx.local.dag.walk) {
    const p = cursor.value
    steps += 1
    if (p.target && p.chan === ch && !seen.has(p.target)) {
      seen.add(p.target)
      targets.push(p.target)
    }
    cursor = await cursor.continue()
  }
  if (!targets.length) return []
  const shown = await cx.host.display(room, targets)
  const on = targets.filter((_t, i) => shown[i]?.pin?.on && !shown[i]?.hidden)
  // A transferred copy pins only what its archive shows.
  const keep = cx.sumOf(room).upgraded
    ? await archiveKeep(cx, room, cx.rooms.get(room)?.next)
    : null
  const recs: EventRecord[] = []
  for (const r of await getEvents(cx.db, room, on))
    if (r.type === 'msg' && r.chan === ch && !(await cx.rootOf(r)) && (!keep || keep(r)))
      recs.push(r)
  return rows(cx, room, recs.slice(0, cx.local.dm.pinsMax))
}
