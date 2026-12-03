import { EVERYONE, timeoutEnd, timeoutEnds } from './acl/rules'
import { ROLE_LOOKS, type Summary } from './acl/summary'
import type { Local } from './limits'
import { time } from '../platform/time'

// The user-facing flows of P2P servers: their copy, and the pure
// decisions behind them. server.ts runs the flows; the components show this copy.

export const OWNER_TEXT = 'The owner is set when the server is created and never changes.'
export const CO_OWNERS_MAX = 8
export const CO_OWNERS_MAX_TEXT = `A server can have up to ${CO_OWNERS_MAX} co-owners.`
export const CO_OWNERS_TEXT =
  'Co-owners (optional). Co-owners can do everything the owner can. You can only add them now.'
export const transferText = (name: string) =>
  `Transferring ownership creates a new copy of this server owned by ${name}. Members, roles, channels and bans move over automatically, and everyone switches to the new copy. Messages from before the transfer stay readable above the new ones; the old copy becomes read-only.`
export const TRANSFER_CO_OWNERS_TEXT =
  'Every co-owner must approve the transfer, including co-owners who have left.'
// A co-owner didn't approve (the name follows): offline (one who left is reached only as a
// contact), or declined.
export const CO_OWNER_OFFLINE_TEXT = 'A co-owner must be online to approve the transfer:'
export const CO_OWNER_DECLINED_TEXT = "A co-owner didn't approve the transfer:"
export const EQUAL_ROLES_TEXT =
  'If two people with the same top role remove each other at about the same time, both removals stand. Someone with a higher role, or the owner, can add either of them back.'
export const HIGHER_ROLES_TEXT =
  "A moderator can't remove someone who, at the same moment, was given a role above theirs."
export const OFFLINE_TEXT =
  "Things you do after being removed or demoted don't count, even if your device hadn't heard about it yet."
export const hiddenRemovedText = (name: string) =>
  `Hidden: sent around the time ${name} was removed.`
export const ROLE_DOWN_TEXT =
  "Members with this role lose its rank at once, including for anything they're doing right now."
export const SYNC_WAIT_TEXT = 'Waiting to sync before applying…'
// The instance's slow mode wording (lib/slowmode.ts slowWait reads it).
export const slowText = (ms: number) => `Slow mode: wait ${Math.ceil(ms / 1000)}s`
export const APPLY_ANYWAY = 'Apply anyway'
export const reachedText = (name: string, n: number) =>
  `Removing ${name} also removed ${n === 1 ? '1 person' : `${n} people`} who joined through ${name}'s invites at the same time.`
export const INVITE_AGAIN = 'Invite them again'
export const UNBAN_TEXT =
  'Only someone with a role at least as high as the person who banned them can unban.'
export const WIPE_TEXT = 'Also hide all their messages'
export const DEVICES_TEXT =
  "You can use several devices at once. A browser restored from a backup becomes a new device; anything the restored copy signed before that doesn't count."
export const CONFLICT_TEXT =
  "This device's history conflicts with another copy of it. Set it up as a new device."
export const QUICK_TEXT = "You're changing this server too quickly. Try again in a few minutes."
export const LONE_TEXT = "You've made many changes while nobody else was around. Try again later."
export const CODE_RETRY_TEXT =
  "If you don't finish joining within about 10 minutes, use the code again."
export const CODE_REVOKE_TEXT =
  'A revoked code stops working everywhere as members sync. People it already let in stay unless a moderator removes them.'
export const CODE_PAUSED_TEXT =
  'Paused on this device: several people used it without joining. Revoke it if it leaked.'
export const CODE_DEATH_TEXT =
  'Codes stop working for good if the person who made them loses the right to invite.'
export const WITHDRAW_TEXT =
  'This cancels the invite. If they already received it, they can still use it to join, now or later; ask a moderator to remove them.'
export const lostText = (time: string) =>
  `Remove this device and undo what it did after ${time}. People who joined through invites from this device after ${time} lose access too.`
export const RECOVERY_TEXT =
  "Set up a new primary with your recovery key. Devices you don't keep are signed out of every server."
export const REAPPLY_TEXT = 'Re-apply these moderation actions'
export const VOUCH_WAIT_TEXT =
  'Waiting for another member to come online. Someone besides the person who invited you must be around before you can join.'
export const VOUCH_INVITER_TEXT = 'Waiting for another member to come online'
export const SYNCING_TEXT = (n: number) =>
  `Syncing the server, ${n} ${n === 1 ? 'change' : 'changes'} so far. Messages show as they arrive.`
export const TRANSFERRED_TEXT = 'Ownership moved to a new copy of this server.'
export const DISPUTED_TEXT = 'Ownership transfer disputed'
export const MIGRATE_DIFF_TEXT = 'The new owner changed the member list during the transfer'
export const CARRY_WAIT_TEXT = 'Moving the old copy over. Waiting for its members to join.'
export const CARRY_HOURLY_TEXT = 'Moving the old copy over. Waiting for the hourly limit.'
export const CARRY_SYNC_TEXT = 'Moving the old copy over. Waiting to sync.'
export const CARRY_FAILED_TEXT = "Couldn't move everything from the old copy over"
export const lostOthersText = (n: number) =>
  `${n === 1 ? 'One of your other devices was' : `${n} of your other devices were`} added here after that time. ${n === 1 ? 'It is' : 'They are'} signed out too: set ${n === 1 ? 'it' : 'them'} up again afterwards.`
export const unsentText = (n: number) =>
  `Removed. ${n === 1 ? 'One of your messages was' : `${n} of your messages were`} not sent again: slow mode.`
export const SLOW_HIDDEN_TEXT = 'Hidden: sent too soon after your last message (slow mode).'
export const OWN_RESIGN_TEXT =
  'Your own messages and changes from this browser since then stay. These changes are signed again from its new key:'
export const TOO_OFTEN_TEXT = "You've done that too often. Try again later."
export const CANT_TEXT = "You can't do that here"
export const TIMED_OUT_TEXT = 'You are timed out in this server.'
export const TOO_BIG_TEXT = 'Too long to send. Make it shorter.'

// What a refusal of one of our own events says: W3(a) and a ban of someone who never
// joined (charged to the same window) are the hourly message; W3(b) is the lone device's; a join
// that waits for a third member (W3(e)); other limits are the generic one.
export const refusalText = (why: string) => {
  switch (why) {
    case 'W3':
      return QUICK_TEXT
    case 'W3b':
      return LONE_TEXT
    case 'W3e':
      return VOUCH_WAIT_TEXT
    case 'forked':
      return CONFLICT_TEXT
    case 'timeout':
      return TIMED_OUT_TEXT
    case 'W3c':
    case 'W3d':
    case 'W3f':
    case 'W3g':
    case 'W5':
    case 'W6':
      return TOO_OFTEN_TEXT
    default:
      return CANT_TEXT
  }
}

// ----- Removals that reach invitees -----

export interface Reached {
  by: string
  lost: string[]
}

// Two readings of "taken along" by a cascade: a member out with no removal of their
// own whose join came through an invite (or a code) of someone removed.
// - takenAlong: for the note to whoever removed them (Invite them again): someone *we* removed
//   (kick, ban or leave) within the last day.
// - cutOut: for the member themself (they keep the ACL and come back when invited again): their
//   inviter was kicked, by anyone, within the last `cutMs` (limits.ts `misc`, a week); a ban or
//   a disowned device means the invitees go for good.
const DAY = 24 * 60 * 60_000
export const cutOut = (s: Summary, ik: string, now: number, lim: Pick<Local['misc'], 'cutMs'>) => {
  const m = s.members[ik]
  if (!m || m.m !== 'leave' || m.rem) return false
  return [m.via, m.code].some(x => {
    const r = x === undefined ? undefined : s.members[x]
    return r?.m === 'leave' && r.remT === 'kick' && now - (r.remTs ?? -Infinity) < lim.cutMs
  })
}

// Those `takenAlong` notes, new in `after`, by removed member.
const takenAlong = (s: Summary, me: string, now: number) => {
  const ours = (x: string) => {
    const r = s.members[x]
    return (
      x !== me &&
      !!r &&
      (r.m === 'leave' || r.m === 'ban') &&
      r.by === me &&
      now - (r.remTs ?? -Infinity) < DAY
    )
  }
  const out = new Map<string, string>()
  for (const [ik, x] of Object.entries(s.members)) {
    if (x.m !== 'leave' || x.rem || ik === me) continue
    const by = [x.via, x.code].find(v => v !== undefined && ours(v))
    if (by) out.set(ik, by)
  }
  return out
}

export const reachedBy = (before: Summary, after: Summary, me: string, now: number): Reached[] => {
  const was = takenAlong(before, me, now)
  const out = new Map<string, string[]>()
  for (const [ik, by] of takenAlong(after, me, now))
    if (was.get(ik) !== by) out.set(by, [...(out.get(by) ?? []), ik])
  return [...out].map(([by, lost]) => ({ by, lost: lost.sort() }))
}

// ----- Moderation waits for sync -----

export interface HeadsReport {
  ik: string
  at: number
  // ACL heads the peer sent that we neither hold nor refused.
  missing: number
}

// A moderation action asked for at `since` may be signed once a member sent its heads after
// that and we hold everything they named.
export const syncedSince = (
  since: number,
  reports: readonly HeadsReport[],
  member: (ik: string) => boolean
) => reports.some(r => r.at >= since && r.missing === 0 && member(r.ik))

// ----- Devices -----

const LOST_LABELS = ['1 hour ago', '1 day ago', '1 week ago']

export const lostTimes = (lim: Pick<Local['misc'], 'lostTimes'>) =>
  LOST_LABELS.map((label, i) => ({ label, ms: lim.lostTimes[i] }))

// What an ACL action did, for lists (re-apply, a lost device's actions): the act, and the member
// it names (shown as a name, masked in streamer mode). `ends`: a timeout that ends one.
export const actParts = (t: string, to?: string, ends = false): { act: string; who?: string } => {
  const named: Record<string, string> = {
    kick: 'Kick',
    ban: 'Ban',
    unban: 'Lift the ban of',
    timeout: ends ? 'Remove the timeout of' : 'Time out',
    uninvite: 'Withdraw the invite of',
    add: 'Invite',
    assign: 'Give a role to',
    revoke: 'Take a role from',
    profile_reset: 'Reset the server profile of',
    admin: 'Change the admin permissions of',
  }
  const plain: Record<string, string> = {
    code: 'Make an invite code',
    code_revoke: 'Revoke an invite code',
    role_create: 'Make a role',
    role_move: 'Move a role',
    role_bits: 'Change what a role may do',
    role_del: 'Delete a role',
    role_meta: 'Change how a role shows',
    profile_mode: 'Change what server profiles may hold',
    store: 'Change how messages are stored',
    channel: 'Change a channel',
    chperm: 'Change who may use a channel',
    category: 'Change a category',
    chcat: 'Move a channel to a category',
    upgrade: 'Move the server to a new copy',
    migrate: 'Carry the server over to a new copy',
    chsep: 'Change a separator',
    settings: 'Change the server settings',
    about: 'Change the server description and icon',
    member_list: 'Change who can view the member list',
    colors: 'Change the server colors',
    features: 'Turn features on or off',
    join_mode: 'Change how people join',
    joins: 'Pause or resume invites',
    files: 'Change how long files are kept',
    auto_state: 'Pause or resume automations',
    hook: 'Change a webhook',
    visitors: 'Change who can visit',
    hook_out: 'Change an outgoing webhook',
    frame: 'Change a frame',
    guest_mod: 'Moderate a guest',
    profile: 'Change their profile',
    device_add: 'Add a device',
    device_revoke: 'Remove a device',
    primary_rotate: 'Recover the account',
    leave: 'Leave',
    join: 'Join',
  }
  if (named[t] && to) return { act: named[t], who: to }
  return { act: plain[t] ?? named[t] ?? 'Sync' }
}

// What a waiting carry-over waits for: the reason the last step was refused.
export const carryWaitText = (why: string | undefined) =>
  why === QUICK_TEXT ? CARRY_HOURLY_TEXT : why === LONE_TEXT ? CARRY_WAIT_TEXT : CARRY_SYNC_TEXT

// Whether the effect of our ACL event `id` (type `t`, content `c`, time `ts`) holds in `s` at
// `now`: what signing it again would bring back after a lost device's removal. Cut or superseded
// changes don't hold; types the summary can't show are never signed again.
const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null)

export const effectHolds = (
  t: string,
  c: Record<string, unknown>,
  id: string,
  me: string,
  s: Summary,
  ts: number,
  now = time().now()
): boolean => {
  const to = typeof c.to === 'string' ? s.members[c.to] : undefined
  const role = typeof c.role === 'string' ? c.role : ''
  switch (t) {
    case 'code':
      return !!s.codes[id]
    case 'code_revoke':
      return typeof c.code === 'string' && !s.codes[c.code]
    case 'add':
      return (
        !!to &&
        ((to.m === 'invite' && !!to.adds?.includes(id)) || (to.m === 'join' && to.via === me))
      )
    case 'kick':
    case 'ban':
    case 'uninvite':
      return !!to && to.rem === id
    case 'unban':
      return !!to && to.m !== 'ban'
    case 'timeout': {
      if (!to) return false
      const until = to.timeoutUntil
      return timeoutEnds({ ts, c })
        ? until === undefined || until <= now
        : until === timeoutEnd({ ts, c })
    }
    case 'admin':
      return c.on === true
        ? to?.admin?.bits === c.bits && to?.admin?.adm === (c.adm === true)
        : !!to && !to.admin
    case 'assign':
      return !!to && to.roles.includes(role)
    case 'revoke':
      return !!to && !to.roles.includes(role)
    case 'role_create':
      return !!s.roles[id]
    case 'role_del':
      return !s.roles[role]
    case 'role_move':
      return s.roles[role]?.pos === c.pos
    case 'role_bits': {
      const bits = role === EVERYONE ? s.everyone : s.roles[role]?.bits
      return bits !== undefined && typeof c.bit === 'number' && ((bits & c.bit) !== 0) === !!c.on
    }
    case 'channel':
      return typeof c.id === 'string' && same(s.channels[c.id], c)
    case 'chperm': {
      if (typeof c.ch !== 'string' || typeof c.subj !== 'string') return false
      const o = s.overwrites?.[c.ch]?.[c.subj] ?? { allow: 0, deny: 0 }
      return o.allow === (c.allow ?? 0) && o.deny === (c.deny ?? 0)
    }
    case 'role_meta': {
      const r = s.roles[role]
      return (
        !!r &&
        (c.name === undefined || r.name === c.name) &&
        (c.color === undefined || r.color === c.color) &&
        (typeof c.ment !== 'boolean' || (r.ment === true) === c.ment) &&
        ROLE_LOOKS.every(k => c[k] === undefined || same(r[k], c[k]))
      )
    }
    case 'category': {
      const k = typeof c.id === 'string' ? s.categories?.[c.id] : undefined
      return c.gone === true
        ? !k
        : !!k && k.name === c.name && k.pos === c.pos && same(k.style ?? k.extra?.style, c.style)
    }
    case 'chcat': {
      const k = typeof c.ch === 'string' ? s.chcats?.[c.ch] : undefined
      return !!k && k.cat === (c.cat ?? null) && k.sync === c.sync
    }
    case 'chsep': {
      const k = typeof c.id === 'string' ? s.separators?.[c.id] : undefined
      return c.gone === true
        ? !k
        : !!k &&
            k.label === c.label &&
            k.pos === c.pos &&
            k.cat === (c.cat ?? null) &&
            same(k.style ?? k.extra?.style, c.style)
    }
    case 'settings':
      return same(s.settings, c)
    case 'profile_mode':
      return (s.profiles ?? 'all') === c.mode
    case 'profile_reset':
      return !!to && to.reset?.last === id
    case 'about':
      return same(s.about, c)
    case 'store':
      return same(s.store, c)
    case 'member_list':
      return same(s.memberList, c)
    case 'colors':
      return same(s.colors, c)
    case 'features':
      return same(s.features, c)
    case 'join_mode':
      return same(s.joinMode, c)
    case 'joins':
      return same(s.joins, c)
    case 'files':
      return same(s.files, c)
    case 'auto_state':
      return same(s.autoState, c)
    case 'hook':
      return typeof c.id === 'string' && (c.gone ? !s.hooks[c.id] : same(s.hooks[c.id], c))
    case 'visitors':
      return same(s.visitors, c)
    case 'hook_out':
      return typeof c.id === 'string' && (c.gone ? !s.hooksOut[c.id] : same(s.hooksOut[c.id], c))
    case 'frame':
      return typeof c.id === 'string' && (c.gone ? !s.frames[c.id] : same(s.frames[c.id], c))
    case 'guest_mod':
      return typeof c.g === 'string' && same(s.guestMods[c.g], c)
    case 'profile':
      return same(s.members[me]?.profile, c)
    default:
      return false
  }
}

// An event's content signed again from a new key: the ids it names that were signed
// again too (its target, reply, thread root, role or code) mapped to their new ones.
export const signedAgain = (c: Record<string, unknown>, ids: ReadonlyMap<string, string>) => {
  const out: Record<string, unknown> = { ...c }
  for (const k of ['target', 'reply', 'thread', 'role', 'code'])
    if (typeof out[k] === 'string') out[k] = ids.get(out[k] as string) ?? out[k]
  return out
}

// ----- Roles -----

// A move that lowers a role (a deny against its holders) warns first.
export const roleMoveWarns = (from: number, to: number) => to < from

// ----- Invite codes posted to the instance -----

export const INVITE_CODE = /\brci1\.[A-Za-z0-9_-]{20,}/
export const hasInviteCode = (text: string) => INVITE_CODE.test(text)
export const INVITE_POST_TEXT =
  'This is a P2P server invite code. Anyone who reads it here, including the instance, can join.'
