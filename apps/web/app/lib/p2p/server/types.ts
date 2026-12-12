import { sha256 } from '../../crypto/hash'
import type { Narrowing } from '../../search_query'
import type { RoomHook } from '../hooks'
import type { OutEvent, RoomOutHook } from '../out_hooks'
import type { GroupKind } from '../../types'
import type { PeerGroups } from '../group_mentions'
import type { P2pPic } from '../pictures'
import { isRecord } from '../../bytes'
import type { AdminFact, Rank } from '../acl/rules'
import type { OverSum } from '../acl/summary'
import type { RoomExtras } from '../../profile_fields'
import type { LockState } from '../../profile_reset'
import type { CategoryStyle, ProfilesMode, SeparatorStyle } from '../../types'
import type { ServerAbout } from '../../server_about'
import type { P2pMemberList } from '../../member_list'
import type { RoomColors } from '../../server_colors'
import type { RoomVisitors } from '../visitors'
import type { RoomFrame } from '../room_frames'
import type { FeatureChoices } from '../../features/state'
import type { RoomJoin } from '../../join_modes'
import { INVITES_PAUSED, type RoomPause } from '../../invite_rules'
import type { Disowned, Reapply } from '../acl_room'
import { b64u, bytesOf, canonical, fromB64u, randomBytes, utf8 } from '../canonical'
import { storedSize } from '../dag'
import { serverWire, type ChanCounts, type Carry, type EventRecord, type P2pStore } from '../db'
import type { Wire } from '../event_v1'
import type { CheckedWire2, WireV2 } from '../event_v2'
import { CO_OWNERS_MAX, slowText } from '../flows'
import type { GossipLimits } from '../gossip'
import { LOCAL, type Local } from '../limits'
import type { P2pNode } from '../node'
import type { AclHost } from '../resolve_host'
import type { Clock } from '../session'
import type { ChannelContent, HistoryVis, Membership, SystemContent } from '../state'
import type { SyncLimits } from '../sync'
import type { VoiceLimits, VoiceUser } from '../voice'
import type { Dms, P2pMessage } from '../dm'
import { clip } from '../rate'
import { jsonObject, jsonOr } from '../../schema'

// P2P servers: groups whose membership, permissions, channels and
// messages live only on their members' devices. Every event is a signed v2 event of one of two
// layers: ACL events (membership, roles, channels, settings) form a DAG every member holds
// whole; content events (messages) hang off an ACL position. The evaluator (acl_room.ts, in a
// worker in the browser) decides every event (admitted, rejected, pending, held) and
// works out the current state and what each message shows; this module stores, syncs and serves
// events, builds our own, and keeps the page's mirror of the state. Rooms sync over the same
// sessions as DMs, with their own message types (prefix `s`), on at most 8 links per room
// (gossip.ts).

export const SERVER = {
  codePeers: 4,
  // Co-owners a new server may list (its genesis must fit in one ACL event).
  coOwners: CO_OWNERS_MAX,
}

// limits.ts `server`. Among them: vouching marks (Rt.vouch), at most one per room every
// `vouchRoomMs` and one per inviter every `vouchInviterMs`; how long a joiner waits for missing
// ACL events before joining with what it has (`joinWaitMs`), and how soon the evaluation cache is
// written after a change (`saveMs`).
export type ServerLimits = Local['server']

export const CODE_PREFIX = 'rci1.'

const TTL_LABELS = ['1 hour', '1 day', '7 days', '30 days']

export const codeTtls = (lim: Pick<ServerLimits, 'codeTtls'>) =>
  TTL_LABELS.map((label, i) => ({ label, ms: lim.codeTtls[i] }))

export const NEEDS_INVITER = 'Someone who can invite must be online'

export const NOBODY_ONLINE =
  'Nobody who can invite is online right now. Try again when one of them is.'

export const BAD_CODE = "This isn't a P2P server invite code."

export const REDEEM_TEXT: Record<string, string> = {
  expired: 'This invite has expired.',
  revoked: 'This invite was revoked.',
  unknown: "This invite isn't valid any more.",
  banned: "You can't join this server.",
  busy: 'Too many people are joining with this invite right now. Try again in a few minutes.',
  closed: 'This server is closed to new members.',
  used: 'This invite has been used up.',
  paused: INVITES_PAUSED,
  password: 'This server needs its password.',
  wrong: 'Wrong password.',
}

export const LEGACY_TEXT = 'Created with an earlier test version. Recreate it.'

export const UPDATE_TEXT = 'Update the app to take part'

export const SYNC_TEXT = 'Waiting to sync. Try again in a moment.'
export const VERIFYING_TEXT = 'Available when verification finishes.'

export const OLD_GONE_TEXT = 'The old copy was removed from this device'

// `who`: a name the message is about, shown apart (streamer mode hides it).
export class ServerError extends Error {
  constructor(
    message: string,
    readonly who?: string
  ) {
    super(message)
  }
}

// Slow mode holds our message in a channel for `waitMs` more.
export class ServerStorageFull extends ServerError {}

export class SlowModeError extends ServerError {
  constructor(readonly waitMs: number) {
    super(slowText(waitMs))
  }
}

export interface InviteCode {
  v: 1
  room: string
  name: string
  // The code's event id (links carry the code's id and its secret).
  code?: string
  secret: string
  peers: string[]
  // The channel it lands in and that channel's name, for "Invited to" before the room is here.
  ch?: string
  chn?: string
}

export const isPeerId = (x: unknown) =>
  typeof x === 'string' && /^rcp-[a-z2-7]{26}(-[1-9])?$/.test(x)

export const encodeCode = (c: InviteCode) => CODE_PREFIX + b64u(utf8(canonical(c)))

export const parseCode = (text: string): InviteCode | null => {
  const t = text.trim()
  if (!t.startsWith(CODE_PREFIX)) return null
  try {
    const x = jsonOr(
      new TextDecoder().decode(fromB64u(t.slice(CODE_PREFIX.length))),
      jsonObject,
      null
    )
    if (
      !isRecord(x) ||
      x.v !== 1 ||
      bytesOf(x.room, 32) === null ||
      typeof x.name !== 'string' ||
      Array.from(x.name).length > 100 ||
      bytesOf(x.secret, 16) === null ||
      !Array.isArray(x.peers) ||
      x.peers.length > SERVER.codePeers ||
      !x.peers.every(isPeerId) ||
      (x.code !== undefined && bytesOf(x.code, 32) === null)
    )
      return null
    const landing =
      typeof x.ch === 'string' &&
      x.ch.length > 0 &&
      x.ch.length <= 64 &&
      typeof x.chn === 'string' &&
      Array.from(x.chn).length <= 100
        ? { ch: x.ch, chn: x.chn }
        : {}
    return {
      v: 1,
      room: x.room as string,
      name: x.name,
      ...(x.code !== undefined ? { code: x.code as string } : {}),
      secret: x.secret as string,
      peers: x.peers as string[],
      ...landing,
    }
  } catch {
    return null
  }
}

export const codeHash = (secret: string) => b64u(sha256(fromB64u(secret)))

// A room's link: the room, its name and the peer ids of up to 4 members who may let people in.
// Anyone with it joins a room whose join mode is `name` (and `password`, with the password).
export interface RoomLink {
  v: 1
  room: string
  name: string
  peers: string[]
}

export const LINK_PREFIX = 'rcl1.'

export const encodeLink = (l: RoomLink) => LINK_PREFIX + b64u(utf8(canonical(l)))

export const parseLink = (text: string): RoomLink | null => {
  const t = text.trim()
  if (!t.startsWith(LINK_PREFIX)) return null
  try {
    const x = jsonOr(
      new TextDecoder().decode(fromB64u(t.slice(LINK_PREFIX.length))),
      jsonObject,
      null
    )
    if (
      !isRecord(x) ||
      x.v !== 1 ||
      bytesOf(x.room, 32) === null ||
      typeof x.name !== 'string' ||
      Array.from(x.name).length > 100 ||
      !Array.isArray(x.peers) ||
      x.peers.length > SERVER.codePeers ||
      !x.peers.every(isPeerId)
    )
      return null
    return { v: 1, room: x.room as string, name: x.name, peers: x.peers as string[] }
  } catch {
    return null
  }
}

// The slot of a code's hourly invites that joins by link take.
export const LINK_SLOT = 'link'

// Whether this device lets in people who come with a link: `auto` for owners and Manage server
// holders.
export type LetIn = 'auto' | 'on' | 'off'

export const CLOSED_TEXT = 'This server is closed to new members.'

export const newShortId = () => b64u(randomBytes(8))

// What @everyone may do in a new server (`everyoneBits` of the rules, as wire bits).
export const EVERYONE_BITS = 38794048

export interface ServerArrival {
  room: string
  ch: string
  rec: EventRecord
  ping: 'mention' | 'reply' | 'reaction' | 'everyone' | 'here' | 'role' | null
  // The authorized groups, with @here fixed to this device's arrival time.
  groups?: PeerGroups
  addressed?: GroupKind[]
  unread: boolean
  // A thread reply (or a reaction to one): the thread's root.
  thread: string | null
}

export const THREAD_ROOT_TEXT = 'Threads only start on channel messages'

export const PIN_TEXT = "You can't pin messages here"

export const PIN_THREAD_TEXT = "Messages in threads can't be pinned"

// What to search P2P servers for (search panel): words, authors, a channel, files, and times
// (unix seconds, exclusive).
export interface SearchQuery {
  visible?: (room: string, ch: string) => boolean
  q: string
  from: readonly string[] | null
  room: string | null
  ch: string | null
  hasFile: boolean
  beforeTs: number | null
  afterTs: number | null
  narrow?: Narrowing
  // The keys a name in `narrow` means.
  people?: (name: string) => ReadonlySet<string>
}

export interface SearchHit {
  room: string
  ch: string
  thread: string | null
  m: P2pMessage
}

export interface MemberView {
  ik: string
  m: Membership
  name: string
  // The name they give themselves, when `name` shows another (a nickname, our petname).
  profileName?: string
  // The nickname and avatar they set for this server, when its mode shows them.
  nick?: string
  av?: RoomExtras['av']
  // The picture this server shows for them: their picture here, else the one of their identity.
  pic?: P2pPic
  // The description and banner color of their profile in this server.
  bio?: string
  bn?: string
  // A moderator locked their profile in this server and the lock runs.
  profileLocked?: true
  // We may reset their profile here, and lift its lock.
  resetProfile?: true
  owner: boolean
  online: boolean
  contact: boolean
  // We outrank them (kick and ban need it).
  below: boolean
  // Invited, and their join waits for a third member; invited only by us.
  waits: boolean
  myInvite: boolean
  // Banned, and our rank is at least that of every ban of them (unban).
  unban: boolean
  // Banned for a time: when it ends (ms), and whether we made that ban.
  banUntil?: number
  banMine?: true
  // Banned: the reason given.
  banReason?: string
  // Timed out: when it ends (ms). The reason only for those who may time members out.
  timeoutUntil?: number
  timeoutReason?: string
  // An admin: the management bits they were given and whether they manage admins.
  admin?: AdminFact
  // What we may do about their admin: make them one, change their permissions, take it away.
  adminActs?: { appoint: boolean; set: boolean; revoke: boolean }
  // Their roles, the highest first, and the highest (the member list groups by it).
  roles: string[]
  top: string | null
  // Joined: when (ms), and the code they joined with, for those who may make invites.
  joinedAt?: number
  // The invite they joined with, and who made it (the code's issuer, else who added them).
  via?: { id: string; label: string; by?: string }
}

// A role, and whether we outrank it: we may change, give and take it.
export interface RoleView {
  id: string
  name: string
  color: number | null
  pos: number
  // How it shows: its emoji icon, whether its members show as a group of their own, whether it
  // colors their names, and its display position (null follows `pos`).
  icon: string | null
  hoist: boolean
  mentionable?: boolean
  tint: boolean
  dpos: number | null
  bits: number
  holders: number
  below: boolean
  // A channel's overwrites hold its holders back: taking it away needs Manage channels.
  held: boolean
}

// A channel we may view, what we may do there (Discord order), whether slow mode leaves
// us out, and its overwrites by subject.
export type ChannelView = {
  id: string
  features?: FeatureChoices
  memberPosts?: boolean
  announcement?: boolean
  autoPublish?: boolean
  followsMax?: number
  deliverers?: 'any' | 'managers'
} & ChannelContent & {
    send: boolean
    exempt: boolean
    // What we hold in the channel, as a canonical mask (lib/perms.ts).
    perms: bigint
    over: Record<string, OverSum>
    // Every member sees it, so its name may leave the server (acl/rules.ts everyoneSees).
    everyoneSees: boolean
    // Its category (null: none, or one that is gone) and whether its overwrites copy the
    // category's.
    cat: string | null
    sync: boolean
  }

// A category of channels, its place, how its header is drawn and its overwrites (which gate
// nothing themselves: the channels that copy them hold copies).
export interface CategoryView {
  id: string
  name: string
  pos: number
  style: CategoryStyle
  over: Record<string, OverSum>
}

// A separator of the channel list: its label, line style, category (null: none, or one that is
// gone) and place among the channels of its list (`pos`, the channels' order).
export interface SeparatorView {
  id: string
  label: string
  style: SeparatorStyle
  cat: string | null
  pos: number
}

// A moderation action waiting for a fresh heads exchange.
export interface ModView {
  id: number
  // What it does ("Kick"), and to whom.
  act: string
  who: string | null
}

// Members a removal of ours took along, by the member we removed.
export interface ReachedView {
  by: string
  lost: string[]
}

// Whether `me` owns server `v` (its owner or a co-owner), so its names are your own text.
export const ownsP2pServer = (
  v: Pick<ServerView, 'owner' | 'owners'> | undefined,
  me: string | null
) => !!v && !!me && (v.owner === me || v.owners.includes(me))

export interface ServerView {
  // We appear offline here: our own row shows offline too.
  hiding?: true
  // The tab reading this room is still waiting for its resolved ACL on disk.
  awaitingAcl?: boolean
  textOnlyChannels?: boolean
  // Bans may end by themselves and wipe a window of messages.
  timedBans?: true
  // Members can be timed out.
  timeouts?: true
  // We may search the members with filters.
  memberSearch?: true
  // When our own timeout here ends (ms).
  timedOutUntil?: number
  // The rules version permissions are decided under.
  rules: number
  id: string
  name: string
  color: number | null
  // What the server is about and how its icon looks.
  about: ServerAbout
  // Who sees the member list.
  memberList: P2pMemberList
  // The header's banner and name colors.
  colors: RoomColors
  // The room's feature choices, by key (`features`).
  features: FeatureChoices
  // How people join.
  join: RoomJoin
  // Invites paused (the `joins` register), with when it ends.
  pause: RoomPause | null
  // Seconds the room keeps a file after it is posted (the `files` register); 0 until removed.
  fileKeep: number
  // The room's incoming webhooks (the `hook` registers), at most 100, and whether we manage them.
  hooks: RoomHook[]
  // The room's outgoing webhooks (the `hook_out` registers), at most 10.
  outHooks: RoomOutHook[]
  hooksManaged: boolean
  // The bridges the room is published through and what visitors may do (the `visitors`
  // register).
  visitors: RoomVisitors
  // The bridges of `visitors` that are in the room now.
  bridgesIn: string[]
  // The room's frames (the `frame` registers), at most 50.
  frames: RoomFrame[]
  me: Membership | null
  joining: boolean
  owner: string | null
  owners: string[]
  perms: number
  rank: Rank
  history: HistoryVis
  // What members may set in their profile here, what we set for ourselves, and whether a
  // moderator's lock on it runs.
  profiles: ProfilesMode
  // Whether we may set a profile of our own here.
  changeProfile: boolean
  profile: RoomExtras
  profileLock: LockState
  // The room's "Encrypt stored messages" switch as admitted here.
  store: import('../../sealing').StoreRegister
  system: SystemContent
  // The channel picked for join and leave lines; null: the first text channel.
  systemPick: string | null
  channels: ChannelView[]
  categories: CategoryView[]
  separators: SeparatorView[]
  roles: RoleView[]
  // Our role ids, also kept in read-only tabs where the member list is not loaded.
  myRoles?: string[]
  everyone: number
  members: MemberView[]
  online: number
  joined: number
  chans: Record<string, import('../db').ChanCounts>
  // Arrival number of the newest stored event: it moves only when stored content changes.
  seq: number
  gap: boolean
  full: boolean
  // Shown read-only, with this text (a server of old or unknown rules).
  readOnly: string | null
  // Who is in each voice channel.
  voice: Record<string, VoiceUser[]>
  mods: ModView[]
  reached: ReachedView[]
  // Our denies the current state doesn't count that we may still make.
  reapply: Reapply[]
  // Why our join waits, whether this device conflicts with another copy of it, and, while the
  // ACL syncs, how many changes we hold.
  joinWait: string | null
  conflict: boolean
  syncing: number | null
  // Shown from a checkpoint while it is verified, or a checkpoint verification refuted (its
  // signer and the device that signed).
  checkpoint: { kind: 'verifying' } | { kind: 'mismatch'; signer: string; dev: string } | null
  // Transferred to a new copy (read-only now), more than one upgrade (the user picks),
  // the copy we followed, and the copy a new one follows.
  upgraded: boolean
  disputed: boolean
  next: string | null
  prev: string | null
  // The new owner's carry-over while it isn't done, and how the member list the new
  // owner carried over differs from the old copy's.
  carry: { state: Carry['state']; why: string | null } | null
  migrateDiff: { added: string[]; removed: string[] } | null
}

// An event of ours that has to reach a member of its server before this device lets it go.
export interface Outgoing {
  room: string
  id: string
}

// What leaving every server took: the servers we are still in, and the leaves to deliver.
export interface Retired {
  kept: string[]
  leaves: Outgoing[]
}

export interface Parked {
  wire: CheckedWire2
  missing: Set<string>
  size: number
}

export interface Mod {
  id: number
  act: string
  who: string | null
  at: number
  force: boolean
  run: () => Promise<unknown>
  done: (v: unknown) => void
  fail: (e: unknown) => void
}

// Someone who redeemed a code with us: they may sync the ACL until `until` to join; the invite
// we posted for them is withdrawn after that unless they joined.
export interface Redeemer {
  code: string
  until: number
  add: string
  // When its invite took one of the code's hourly slots (none: it was invited already).
  at?: number
}

export interface ServerDeps {
  listPing?: (room: string, channel: string) => boolean
  onOwnMessage?: (room: string, channel: string) => void
  // What happened in a room whose outgoing webhooks we keep, for our own instance to send.
  roomEvents?: (room: string, events: OutEvent[]) => void
  node: P2pNode
  store: P2pStore
  dms: Dms
  clock?: Clock
  random?: () => number
  // The account's limits (limits.ts); `limits` (sync), `gossip`, `voice` and the budgets below
  // override parts.
  local?: Readonly<Local>
  limits?: Partial<SyncLimits>
  gossip?: Partial<GossipLimits>
  voice?: Partial<VoiceLimits>
  // The publishing device's maximum when a manager changes a voice channel's user limit.
  voiceUserLimitMax?: () => number
  voiceFull?: () => void
  roomCap?: number
  totalCap?: number
  roomBytes?: number
  totalBytes?: number
  serverCap?: number
  serverBytes?: number
  // Images in servers up to this size are fetched as soon as they arrive (0: never).
  autoMax?: () => number
  attachments?: () => boolean
  ownFeatureChoices?: () => import('../../features/state').FeatureChoices
  // Where the evaluator runs (a worker in the browser).
  resolver?: AclHost
  // What we say about our own mic and sound in voice channels.
  audio?: () => { muted: boolean; deafened: boolean }
  // The instance whose media server our voice can go through (its host), or null.
  sfuHost?: () => string | null
  // Whether we let in people who come with the room's link.
  letIn?: () => LetIn
  // "Run automations on this device", as this account chose it for this identity.
  automations?: () => import('../../automation_device').DeviceRuns
  // This device would run automations of `authors` in `room` and asks the member first.
  askAutomations?: (room: string, authors: string[]) => void
  // What this device carried out of an automation at its turn.
  automationRan?: (room: string, ran: import('./triggers').AutomationRan) => void
  // How we chose to show in a room, and whether the account appears offline everywhere else.
  statusChoice?: (room: string) => import('../../place_presence').StatusChoice
  appearsOffline?: () => boolean
  // The name this device vouches for in place of the one a member gives themselves (a bridge
  // the device's instance signed for); null for everyone else.
  titled?: (ik: string) => string | null
  // On a bridge: the links its instance keeps for a room's frames; null when it has none yet.
  frameLinks?: (room: string) => import('../room_frames').FrameLink[] | null
}

export const MENTION_EVERYONE = /(^|[^\p{L}\p{N}\p{M}_])@everyone(?![\p{L}\p{N}\p{M}_])/iu

export interface EmitOpts {
  // Recheck the local content head under the device signing lock.
  sealOf?: string
  // A decision that acts on content already seen sorts after it, even in the same millisecond.
  afterMs?: number
  L?: 'a' | 'c'
  to?: string
  // A position to sign at instead of the heads.
  ap?: string[]
}

export interface LockLike {
  request: (name: string, cb: () => Promise<unknown>) => Promise<unknown>
}

export const webLocks = (): LockLike | null =>
  typeof navigator !== 'undefined' && navigator.locks
    ? (navigator.locks as unknown as LockLike)
    : null

export const sizeOfWire = (w: WireV2) => storedSize(w as unknown as Wire)

// A line made from an event (join, leave, pin), about `ik`.
export const systemRow = (rec: EventRecord, ik: string): P2pMessage => ({
  id: rec.id,
  sender: ik,
  ts: rec.effTs,
  sentTs: serverWire(rec).ev.ts,
  sortKey: rec.sortKey,
  seq: rec.seq,
  body: '',
  reply: null,
  mentions: [],
  fwd: null,
  att: [],
  edited: null,
  reactions: [],
  pinned: null,
  late: false,
  pending: false,
  failed: false,
  call: null,
})

export interface Migrated {
  members: string[]
  bans: string[]
  marks: Record<string, number>
  done: boolean
}

export const RESIGN_ACL = [
  'add',
  'uninvite',
  'kick',
  'ban',
  'unban',
  'timeout',
  'role_create',
  'role_move',
  'role_bits',
  'role_del',
  'assign',
  'revoke',
  'admin',
  'channel',
  'chperm',
  'settings',
  'role_meta',
  'profile_mode',
  'profile_reset',
  'about',
  'member_list',
  'colors',
  'features',
  'chfeatures',
  'intake',
  'annc',
  'fol',
  'fwr',
  'hook',
  'hook_out',
  'frame',
  'guest_mod',
  'join_mode',
  'joins',
  'files',
  'auto_state',
  'visitors',
  'category',
  'chcat',
  'chsep',
  'code',
  'code_revoke',
]

// A server in the lost-device preview: what the device did, when we received each of
// its ACL events, and whether this browser's key there came after the trusted point (what it
// signed that stops counting is signed again from the new key).
export interface LostRoom extends Disowned {
  room: string
  at: Record<string, number>
  // This browser's own ACL changes the new key signs again (its key came after the trusted point).
  resign: { id: string; t: string; to?: string; ends?: true }[]
  // Our other devices added since the trusted point: the rotation signs them out too.
  others: string[]
}

// A row that shows in place of a message without its content.
export const placeholder = (r: EventRecord) => systemRow(r, r.sender)

// A channel's counters with `n` pings taken off (of `thread`'s, when given).
export const lessPings = (old: ChanCounts, n: number, thread: string | null): ChanCounts => {
  const next: ChanCounts = { ...old, pings: Math.max(0, old.pings - n) }
  if (thread && old.threads?.[thread]) {
    const threads = { ...old.threads }
    const left = threads[thread] - n
    if (left > 0) threads[thread] = left
    else delete threads[thread]
    if (Object.keys(threads).length) next.threads = threads
    else delete next.threads
  }
  return next
}

export type ChannelPatch = {
  name?: string
  topic?: string
  gone?: true
  restrict_view?: boolean
  sensitive?: boolean
  text_only?: boolean
  restrict_send?: boolean
  slow?: number
  userLimit?: number
}

export const NO_ROOM_TEXT = 'No room for a new role below your highest role. Move a role first.'

// Positions are absolute: a new role goes below the lowest, leaving `roleStep` between, else
// into a gap below `cap` (our own top role's position), else (owners) above every role; never
// onto a position a role has. Null: no room below `cap`.
export const newRolePos = (
  positions: number[],
  cap = Infinity,
  lim: Pick<ServerLimits, 'roleStep'> = LOCAL.server
): number | null => {
  const step = lim.roleStep
  const s = [...new Set(positions)].sort((a, b) => a - b)
  if (!s.length) return Number.isFinite(cap) ? null : step * step
  if (s[0] > 0) {
    const p = s[0] > step ? s[0] - step : Math.floor(s[0] / 2)
    return p < cap ? p : null
  }
  for (let i = 0; i < s.length; i++) {
    const hi = Math.min(s[i + 1] ?? Infinity, cap)
    if (hi === Infinity) return s[i] + step
    if (hi - s[i] >= 2) return Math.floor((s[i] + hi) / 2)
    if (hi === cap) break
  }
  return null
}

export const roleName = (x: unknown, lim: Pick<ServerLimits, 'roleNameMax'>) =>
  typeof x === 'string' && x.trim() ? clip(x.trim(), lim.roleNameMax) : 'Role'

export const sortRoles = (ids: string[], at: Map<string, number>) =>
  ids.filter(id => at.has(id)).sort((a, b) => at.get(a)! - at.get(b)!)
