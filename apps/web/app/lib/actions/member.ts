import { dmOpenBlock, friendBlock, reportBlock } from '../policy'
import { displayName } from '../p2p/contacts'
import { client } from '../client/client'
// A person's menu: a member row, someone who interacted, a friend or request row, a sidebar DM's
// other person, and a message's author.

import { openMemberNotes } from '../place/member_notes'
import { askKick, openBan, openReport, openTimeout } from '../place/moderation'
import { HostedServer, P2pRoom } from '../place/place'
import { mayTakeRole, viewCan } from '../p2p/roles'
import { ownsP2pServer, type RoleView } from '../p2p/server/types'
import { P } from '../p2p/state'
import { peerTimeout } from '../timeouts'
import { editsRoomProfile } from '../server_profile_editor'
import { takePeerRole } from './role'
import { featureAt, isUnsupported } from '../place/feature'
import { invites as invitesFeature } from '../place/invites'
import { onboarding as onboardingFeature } from '../place/onboarding'
import {
  AtSign,
  Check,
  Eraser,
  Flag,
  IdCard,
  LockOpen,
  MessageCircle,
  ShieldMinus,
  ShieldPlus,
  UserCheck,
  UserMinus,
  UserPlus,
  UserX,
  X,
} from 'lucide-react'
import { copyText } from '../clipboard'
import { canModerate, canPromote, canRevoke, canTransferTo, memberPerms, rolePerms } from '../rules'
import {
  changeableRoles,
  memberOf,
  memberState,
  mayEditProfile,
  memberTimeout,
  myPerms,
  profileLockedFor,
  profilesShown,
  myRolePerms,
  orderWith,
  type ContextMenuItem,
} from '../store'
import type { RChatState } from '../store_types'
import { isNotice } from '../system_messages'
import { Perm, hasPerm, type Member, type UserRef } from '../types'
import { isKeyedAuthor, isWebhookMessage } from '../webhooks'
import { ctxFor, markedLabelsOf } from './ctx'
import { signedIn } from './global'
import { itemFor } from './menu'
import { copiesAll } from './message'
import { noLongerAvailable } from './registry'
import type { Action, ActionCtx, ArgChoice, MemberWhere } from './types'
import { unnamed, labelWith } from '../names'

// The person on a row of one of `where`; a sidebar DM counts as `dm`.
const person = (ctx: ActionCtx, ...where: MemberWhere[]): UserRef | null => {
  const t = ctx.target
  if (t.kind === 'member') return where.includes(t.where) ? t.user : null
  if (t.kind === 'dm') return where.includes('dm') && t.where === 'sidebar' ? t.dm.other : null
  return null
}

// A message list: a channel's, a DM's or a thread's.
type List = 'c' | 'd' | 't'

// The author of a message in one of `lists`, as a signed-in account sees them: never a notice's
// or a webhook's.
const author = (ctx: ActionCtx, ...lists: List[]): UserRef | null => {
  const t = ctx.target
  if (t.kind !== 'message' || !signedIn(ctx.s)) return null
  const m = t.message
  if (isNotice(m) || isWebhookMessage(m)) return null
  return lists.some(l => t.list.startsWith(l)) ? m.author : null
}

// In the thread panel, the author's rows come after select and delete.
const inThread = (ctx: ActionCtx) => ctx.target.kind === 'message' && ctx.target.list[0] === 't'

// Someone else, not a webhook, seen by a signed-in account.
const someoneElse = (s: RChatState, u: UserRef | null): UserRef | null =>
  u && signedIn(s) && !isKeyedAuthor(u.username) && u.username !== s.me?.username ? u : null

const known = (s: RChatState, username: string) =>
  [s.friends, s.onlineFriends, s.incomingRequests, s.outgoingRequests].some(p =>
    p.list.some((x: { user: UserRef }) => x.user.username === username)
  )

const isFriend = (s: RChatState, username: string) =>
  [s.friends, s.onlineFriends].some(p => p.list.some(f => f.user.username === username))

const asking = (s: RChatState, username: string, incoming: boolean) =>
  (incoming ? s.incomingRequests : s.outgoingRequests).list.some(r => r.user.username === username)

const userRef = (u: UserRef): UserRef => ({
  username: u.username,
  display_name: u.display_name,
  avatar_kind: u.avatar_kind,
  avatar_color: u.avatar_color,
  avatar_image: u.avatar_image,
})

// Whether the person is blocked now, or null when the row offers no block.
const blockable = (ctx: ActionCtx): boolean | null => {
  const u = someoneElse(
    ctx.s,
    person(ctx, 'list', 'interacted', 'friend', 'request', 'dm') ?? author(ctx, 'c', 'd', 't')
  )
  return u && !!ctx.s.blocked[u.username]
}

// Opens the DM; on narrow screens the full screen panel closes so the DM shows.
export const messageFriend = (user: UserRef, acct = client.shown()) => {
  if (acct !== client.shown() && !client.show(acct)) return
  const s = acct.store.getState()
  if (window.matchMedia('(max-width: 767px)').matches) s.closePanel()
  void s.startDm(user.username)
}

// A server member's row as a moderator sees it: your rights, theirs, and whether it is you.
interface Seat {
  server: string
  user: UserRef
  self: boolean
  // On a message's author rather than a member list row.
  message: boolean
  perms: bigint
  siteAdmin: boolean
  row: Member | undefined
  left: boolean
  // Your rights reach theirs.
  over: boolean
}

// A member list row, or the author of a message in a channel.
const seatedAt = (ctx: ActionCtx): { user: UserRef; server: string } | null => {
  const t = ctx.target
  if (t.kind === 'member')
    return t.where === 'list' && t.server !== null ? { user: t.user, server: t.server } : null
  const user = author(ctx, 'c')
  return user && ctx.server !== null ? { user, server: ctx.server } : null
}

const seatOf = (ctx: ActionCtx): Seat | null => {
  const { s } = ctx
  const at = seatedAt(ctx)
  if (!signedIn(s) || !s.me || !at) return null
  const { user, server } = at
  const perms = myPerms(s, server)
  const siteAdmin = s.me.is_site_admin
  const row = memberOf(s, server, user.username)
  return {
    server,
    user,
    self: user.username === s.me.username,
    message: ctx.target.kind === 'message',
    perms,
    siteAdmin,
    row,
    left: memberState(s, server, user.username) === null,
    over: canModerate(
      perms,
      siteAdmin,
      memberPerms(row, s.servers[server]?.roles ?? []),
      orderWith(s, server, user.username)
    ),
  }
}

const may = (ctx: ActionCtx, perm: bigint, test: (seat: Seat) => boolean) => {
  const seat = seatOf(ctx)
  return !!seat && hasPerm(seat.perms, perm) && test(seat)
}

// Runs `f` on the member a moderation row is about.
const onSeat = (f: (seat: Seat, ctx: ActionCtx) => void) => (ctx: ActionCtx) => {
  const seat = seatOf(ctx)
  if (seat) f(seat, ctx)
}

const timeOut = (ctx: ActionCtx) => {
  const at = memberAt(ctx)
  const seat = seatOf(ctx)
  if (at?.timeout) openTimeout(at.place, at.who, seat ? userRef(seat.user) : undefined)
}

// A message's menu offers admin rows only on someone else's.
const notOwnMessage = (seat: Seat) => !seat.message || !seat.self

// A role choice's value says what it does: `+<id>` assigns the role, `-<id>` removes it.
const roleChoices = (ctx: ActionCtx) => {
  const seat = seatOf(ctx)
  if (!seat || !hasPerm(seat.perms, Perm.AssignRoles)) return []
  const held = seat.row?.role_ids ?? []
  return changeableRoles(ctx.s, seat.server, seat.user.username).map(r => {
    const remove = held.includes(r.id)
    const role = markedLabelsOf(ctx).covered(r.name, 'this role', true)
    return {
      value: `${remove ? '-' : '+'}${r.id}`,
      label: remove ? labelWith`Remove ${role}` : labelWith`Assign ${role}`,
      name: true,
      danger: remove,
    }
  })
}

// The role choices for a server member, as their own menu (server settings' Roles button).
export const roleItems = (
  server: string,
  user: UserRef,
  acct = client.shown()
): ContextMenuItem[] =>
  itemFor(
    'member_roles',
    ctxFor(acct.store.getState(), { kind: 'member', user, server, where: 'list' }, 'menu', acct)
  )?.submenu ?? []

const onMember = { scope: 'member', targets: ['member'] } as const
const onMemberOrAuthor = { scope: 'member', targets: ['member', 'message'] } as const

// A member as a moderator's rows act on them, hosted or P2P: the place, who they are there
// and what the reader may do to them.
interface MemberAt {
  place: HostedServer | P2pRoom
  who: string
  self: boolean
  notes: boolean
  kick: boolean
  ban: boolean
  report: boolean
  // The Waiting Room and invite rows say what they do in this place.
  waiting: string | null
  invites: string | null
  timeout: { on: boolean; lift(): void } | null
  reset: (() => void) | null
  unlock: (() => void) | null
  promote: (() => void) | null
  revoke: (() => void) | null
  profile: (() => void) | null
  roles: ArgChoice[]
  setRole(value: string, ctx: ActionCtx): void
  // What Copy ID copies, and what the row calls it.
  id: { text: string; label: 'Copy User ID' | 'Copy Identity Key' }
}

const WAITING_HOSTED =
  'They keep their roles but can only read until a moderator lets them in again.'
const WAITING_P2P = 'This takes the Member role from them. Only a Let in gives it back.'

const hostedMember = (ctx: ActionCtx): MemberAt | null => {
  const seat = seatOf(ctx)
  if (!seat) return null
  const { s, acct } = ctx
  const store = () => acct.store.getState()
  const { server, user } = seat
  const place = HostedServer.open(acct, server)
  const over = !seat.self && !seat.left && seat.over
  const can = (perm: bigint) => hasPerm(seat.perms, perm)
  const resets = over && can(Perm.ManageProfiles) && profilesShown(s, server)
  const timed = memberTimeout(s, server, user.username) !== null
  const roles = s.servers[server]?.roles ?? []
  return {
    place,
    who: user.username,
    self: seat.self,
    notes: !seat.self && !seat.left && can(Perm.Kick),
    kick: over && can(Perm.Kick),
    ban: over && can(Perm.BanMembers),
    report:
      !seat.self && !s.guest && (s.settings.server_reports || !!reportBlock(s, 'server_reports')),
    waiting:
      s.settings.server_onboarding !== false && over && can(Perm.Kick) ? WAITING_HOSTED : null,
    invites:
      over && can(Perm.ManageInvites)
        ? 'Revoke every invite link of theirs here? Nobody can join with them after that.'
        : null,
    timeout:
      over && can(Perm.TimeoutMembers)
        ? { on: timed, lift: () => void store().removeTimeout(server, user.username) }
        : null,
    reset: resets
      ? () => store().openDialog({ kind: 'profile_reset', server, user: userRef(user) })
      : null,
    unlock:
      resets && profileLockedFor(s, server, user.username)
        ? () => void store().unlockMemberProfile(server, user.username)
        : null,
    promote:
      can(Perm.ManageAdmins) &&
      notOwnMessage(seat) &&
      !seat.row?.is_admin &&
      canPromote(seat.perms, seat.siteAdmin)
        ? () => void store().grantAdmin(server, user.username)
        : null,
    revoke:
      can(Perm.ManageAdmins) &&
      notOwnMessage(seat) &&
      !!seat.row?.is_admin &&
      canRevoke(seat.perms, seat.siteAdmin, seat.row.perms, rolePerms(seat.row, roles))
        ? () => acct.store.menu.revokeAdminFor(server, user.username)
        : null,
    profile:
      seat.self && mayEditProfile(s, server)
        ? () => store().openDialog({ kind: 'server_profile', server })
        : null,
    roles: roleChoices(ctx),
    setRole: (value, at) => {
      const pick = /^([+-])(\d+)$/.exec(value)
      if (seat.left || !pick || !roleChoices(at).some(c => c.value === value)) {
        noLongerAvailable(at)
        return
      }
      const id = Number(pick[2])
      void (pick[1] === '-'
        ? store().unassignRole(server, id, user.username)
        : store().assignRole(server, id, user.username))
    },
    id: { text: user.username, label: 'Copy User ID' },
  }
}

const peerMember = (ctx: ActionCtx): MemberAt | null => {
  const t = ctx.target
  const app = ctx.identity
  if (t.kind !== 'p2p_member' || !app) return null
  const { v, m } = t
  const me = app.useP2p.getState().me
  const place = P2pRoom.open(app, v.id)
  const self = m.ik === me
  const can = (bit: number) => viewCan(v, bit)
  const over = (bit: number) => can(bit) && m.below && !self
  const joined = m.m === 'join'
  const resets = m.resetProfile && v.profiles !== 'off' && !v.upgraded
  const own = ownsP2pServer(v, me)
  const say = markedLabelsOf(ctx)
  const mayGive = (r: RoleView) =>
    can(P.ManageRoles) && r.below && joined && !self && m.below && !m.owner
  const roles = joined
    ? v.roles.flatMap((r): ArgChoice[] => {
        const holds = m.roles.includes(r.id)
        if (holds ? !mayTakeRole(v, m, r, me) : !mayGive(r)) return []
        const role = say.covered(r.name, 'this role', own)
        return [
          {
            value: `${holds ? '-' : '+'}${r.id}`,
            label: holds ? labelWith`Remove ${role}` : labelWith`Assign ${role}`,
            name: true,
            danger: holds,
          },
        ]
      })
    : []
  const timesOut = over(P.TimeoutMembers) && v.timeouts === true && joined && !m.owner
  return {
    place,
    who: m.ik,
    self,
    notes: !self && joined && can(P.Kick),
    kick: over(P.Kick) && joined,
    ban: over(P.Ban) && m.m !== 'ban',
    report: v.me === 'join' && !self,
    waiting: over(P.ManageRoles) && joined ? WAITING_P2P : null,
    invites: over(P.ManageServer)
      ? 'Revoke every invite code of theirs here? Nobody can join with them after that.'
      : null,
    timeout: timesOut
      ? { on: peerTimeout(m) !== null, lift: () => void app.p2pServer.untimeout(v.id, m.ik) }
      : null,
    reset: resets
      ? () => app.p2p.openDialog({ kind: 'profile_reset', room: v.id, ik: m.ik })
      : null,
    unlock: resets && m.profileLocked ? () => void app.p2pServer.unlockProfile(v.id, m.ik) : null,
    promote:
      m.adminActs?.appoint === true
        ? () => app.p2p.openDialog({ kind: 'admin', room: v.id, ik: m.ik })
        : null,
    revoke:
      m.adminActs?.revoke === true
        ? () =>
            ctx.acct.store.getState().askConfirm({
              title: 'Revoke Admin',
              body: `Take admin away from ${ctx.s.streamer ? 'this member' : m.name}? They keep their roles.`,
              confirm: 'Revoke',
              action: app.inIdentity(() => void app.p2pServer.setAdmin(v.id, m.ik, null)),
            })
        : null,
    profile:
      self && editsRoomProfile(v)
        ? () => app.p2p.openDialog({ kind: 'server_profile', room: v.id })
        : null,
    roles,
    setRole: (value, at) => {
      const r = v.roles.find(x => x.id === value.slice(1))
      if (!r || !roles.some(c => c.value === value)) return noLongerAvailable(at)
      if (value.startsWith('-')) takePeerRole(app, v, m, r, at.acct)
      else void app.p2pServer.assignRole(v.id, m.ik, r.id)
    },
    id: { text: m.ik, label: 'Copy Identity Key' },
  }
}

const memberAt = (ctx: ActionCtx) => hostedMember(ctx) ?? peerMember(ctx)

// A P2P contact as it is now; none once it is gone.
const peerContact = ({ target, identity }: ActionCtx) => {
  if (target.kind !== 'p2p_contact' || !identity) return null
  const c = identity.useP2p.getState().contacts.find(x => x.ik === target.c.ik)
  return c ? { app: identity, c } : null
}

// A P2P contact request waiting for our answer.
const peerRequest = ({ target, identity }: ActionCtx) => {
  if (target.kind !== 'p2p_contact' || !identity) return null
  const now = identity.useP2p.getState().contacts.find(c => c.ik === target.c.ik)
  return now?.state === 'incoming' ? { app: identity, ik: now.ik } : null
}

const onRequest = { scope: 'member', targets: ['member', 'p2p_contact'] } as const

const maskedFor = (ctx: ActionCtx, bit: bigint) => {
  const seat = seatOf(ctx)
  if (!seat || seat.self || seat.left || seat.siteAdmin) return false
  const detail = ctx.s.servers[seat.server]
  const masked = detail?.moderation_masked ?? 0n
  return (
    (masked & bit) !== 0n &&
    canModerate(
      seat.perms | masked,
      false,
      memberPerms(seat.row, detail?.roles ?? []),
      orderWith(ctx.s, seat.server, seat.user.username)
    )
  )
}
const unavailableUntilSetup = (bit: bigint) => ({
  disabled: (ctx: ActionCtx) => maskedFor(ctx, bit),
  subtitle: (ctx: ActionCtx) =>
    maskedFor(ctx, bit)
      ? 'Your moderator tools here are off until you set up two-factor.'
      : undefined,
})

const onModerated = { scope: 'member', targets: ['member', 'message', 'p2p_member'] } as const

export const memberActions: Action[] = [
  {
    id: 'member_dm',
    unavailable: ({ s, target, member }) =>
      target.kind === 'p2p_member' ? null : dmOpenBlock(s, member?.username),
    title: 'Direct Message',
    icon: MessageCircle,
    ...onModerated,
    order: 200,
    available: ctx => {
      const t = ctx.target
      if (t.kind === 'p2p_member')
        return (
          ctx.identity?.useP2p.getState().contacts.find(c => c.ik === t.m.ik)?.state === 'mutual'
        )
      return (
        signedIn(ctx.s) && (person(ctx, 'list', 'interacted') ?? author(ctx, 'c', 'd')) !== null
      )
    },
    run: ctx => {
      const t = ctx.target
      if (t.kind === 'p2p_member' && ctx.identity) {
        ctx.identity.p2p.openHome()
        return void ctx.identity.p2pDm.openDm(t.m.ik)
      }
      if (ctx.member) void ctx.acct.store.getState().startDm(ctx.member.username)
    },
  },
  {
    id: 'friend_message',
    unavailable: ({ s, target, member }) =>
      target.kind === 'p2p_contact' ? null : dmOpenBlock(s, member?.username),
    title: 'Message',
    icon: MessageCircle,
    scope: 'member',
    targets: ['member', 'p2p_contact'],
    order: 200,
    orderFor: ctx => (ctx.target.kind === 'p2p_contact' ? 100 : 200),
    available: ctx => {
      if (ctx.target.kind === 'p2p_contact') return peerContact(ctx)?.c.state === 'mutual'
      const u = someoneElse(ctx.s, person(ctx, 'friend'))
      return !!u && isFriend(ctx.s, u.username)
    },
    run: ctx => {
      const peer = peerContact(ctx)
      if (peer) return void peer.app.p2pDm.openDm(peer.c.ik)
      if (ctx.member) messageFriend(ctx.member, ctx.acct)
    },
  },
  {
    id: 'member_profile_self',
    title: 'Edit Server Profile',
    icon: IdCard,
    ...onModerated,
    order: 210,
    available: ctx => !!memberAt(ctx)?.profile,
    run: ctx => memberAt(ctx)?.profile?.(),
  },
  {
    id: 'member_moderator_setup',
    title: 'Set up two-factor',
    scope: 'member',
    targets: ['member', 'message'],
    order: 399,
    available: ctx => maskedFor(ctx, Perm.Kick | Perm.BanMembers | Perm.TimeoutMembers),
    run: ctx =>
      ctx.acct.store
        .getState()
        .openDialog({ kind: 'settings', section: 'security', focus: 'totp_on' }),
  },
  {
    id: 'member_notes',
    title: 'Staff notes',
    secret: true,
    ...onModerated,
    order: 397,
    available: ctx => !!memberAt(ctx)?.notes,
    run: ctx => {
      const at = memberAt(ctx)
      if (at?.notes) openMemberNotes(at.place, at.who, false)
    },
  },
  {
    id: 'member_warn',
    title: 'Warn',
    secret: true,
    danger: true,
    ...onModerated,
    order: 398,
    available: ctx => !!memberAt(ctx)?.kick,
    run: ctx => {
      const at = memberAt(ctx)
      if (at?.kick) openMemberNotes(at.place, at.who, true)
    },
  },
  {
    id: 'member_kick',
    title: 'Kick',
    danger: true,
    ...onModerated,
    order: 400,
    ...unavailableUntilSetup(Perm.Kick),
    available: ctx => !!memberAt(ctx)?.kick || maskedFor(ctx, Perm.Kick),
    run: ctx => {
      const at = memberAt(ctx)
      if (at?.kick) askKick(at.place, at.who)
    },
  },
  {
    id: 'member_send_to_waiting_room',
    title: 'Send to the Waiting Room',
    danger: true,
    ...onModerated,
    order: 401,
    available: ctx => !!memberAt(ctx)?.waiting,
    run: ctx => {
      const at = memberAt(ctx)
      const here = at && featureAt(onboardingFeature, at.place)
      if (!at?.waiting || !here || isUnsupported(here)) return
      ctx.acct.store.getState().askConfirm({
        title: 'Send to the Waiting Room',
        body: at.waiting,
        confirm: 'Send',
        action: () => void here.waiting.hold(at.who),
      })
    },
  },
  {
    id: 'member_revoke_invites',
    title: 'Revoke Their Invites',
    danger: true,
    ...onModerated,
    order: 407,
    available: ctx => !!memberAt(ctx)?.invites,
    run: ctx => {
      const at = memberAt(ctx)
      const here = at && featureAt(invitesFeature, at.place)
      if (!at?.invites || !here || isUnsupported(here)) return
      ctx.acct.store.getState().askConfirm({
        title: 'Revoke Their Invites',
        body: at.invites,
        confirm: 'Revoke all',
        action: () => void here.revokeAll(at.who),
      })
    },
  },
  {
    id: 'member_report',
    unavailable: ({ s, target }) =>
      target.kind === 'p2p_member' ? null : reportBlock(s, 'server_reports'),
    title: 'Report Member',
    icon: Flag,
    ...onModerated,
    order: 405,
    available: ctx => !!memberAt(ctx)?.report,
    run: ctx => {
      const at = memberAt(ctx)
      if (at?.report) openReport(at.place, { kind: 'member', who: at.who })
    },
  },
  {
    id: 'member_ban',
    title: 'Ban from server',
    danger: true,
    ...onModerated,
    order: 410,
    ...unavailableUntilSetup(Perm.BanMembers),
    available: ctx => !!memberAt(ctx)?.ban || maskedFor(ctx, Perm.BanMembers),
    run: ctx => {
      const at = memberAt(ctx)
      if (at?.ban) openBan(at.place, at.who)
    },
  },
  {
    id: 'member_timeout',
    title: 'Time Out',
    label: ctx => unnamed(memberAt(ctx)?.timeout?.on ? 'Change Timeout' : 'Time Out'),
    danger: true,
    dangerFor: ctx => !memberAt(ctx)?.timeout?.on,
    ...onModerated,
    order: 420,
    ...unavailableUntilSetup(Perm.TimeoutMembers),
    available: ctx => !!memberAt(ctx)?.timeout || maskedFor(ctx, Perm.TimeoutMembers),
    menuRun: timeOut,
    run: timeOut,
  },
  {
    id: 'member_timeout_remove',
    title: 'Remove Timeout',
    ...onModerated,
    order: 430,
    available: ctx => !!memberAt(ctx)?.timeout?.on,
    run: ctx => memberAt(ctx)?.timeout?.lift(),
  },
  {
    id: 'member_profile_reset',
    title: 'Reset Server Profile',
    icon: Eraser,
    danger: true,
    ...onModerated,
    order: 432,
    available: ctx => !!memberAt(ctx)?.reset,
    menuRun: ctx => memberAt(ctx)?.reset?.(),
    run: ctx => memberAt(ctx)?.reset?.(),
  },
  {
    id: 'member_profile_unlock',
    title: 'Unlock Server Profile',
    icon: LockOpen,
    ...onModerated,
    order: 434,
    available: ctx => !!memberAt(ctx)?.unlock,
    run: ctx => memberAt(ctx)?.unlock?.(),
  },
  {
    id: 'member_revoke_admin',
    title: 'Revoke Admin',
    icon: ShieldMinus,
    danger: true,
    ...onModerated,
    order: 440,
    available: ctx => !!memberAt(ctx)?.revoke,
    run: ctx => memberAt(ctx)?.revoke?.(),
  },
  {
    id: 'member_promote_admin',
    title: 'Promote to Admin',
    icon: ShieldPlus,
    ...onModerated,
    order: 440,
    available: ctx => !!memberAt(ctx)?.promote,
    run: ctx => memberAt(ctx)?.promote?.(),
  },
  {
    id: 'member_transfer_admin',
    title: 'Transfer Admin',
    danger: true,
    ...onMemberOrAuthor,
    order: 450,
    available: ctx =>
      may(
        ctx,
        Perm.ManageAdmins,
        ({ self, row, perms, siteAdmin, server }) =>
          !self && canTransferTo(perms, siteAdmin, row?.perms ?? 0n, myRolePerms(ctx.s, server))
      ),
    run: onSeat(({ server, user }, ctx) =>
      ctx.acct.store.menu.confirmTransfer(server, user.username)
    ),
  },
  {
    id: 'member_roles',
    title: 'Assign Role',
    ...onModerated,
    order: 460,
    args: [
      { kind: 'choice', name: 'role', prompt: 'Role', choices: ctx => memberAt(ctx)?.roles ?? [] },
    ],
    available: ctx => !!memberAt(ctx)?.roles.length,
    run: (ctx, { role }) => {
      const at = memberAt(ctx)
      if (at && role !== undefined) at.setRole(role, ctx)
      else noLongerAvailable(ctx)
    },
  },
  {
    id: 'member_friend_add',
    unavailable: ({ s }) => friendBlock(s),
    title: 'Add friend',
    icon: UserPlus,
    ...onMember,
    targets: ['member', 'dm', 'message'],
    order: 470,
    orderFor: ctx => (inThread(ctx) ? 520 : 470),
    available: ctx => {
      const { s } = ctx
      const u = someoneElse(
        s,
        person(ctx, 'list', 'interacted', 'dm') ?? author(ctx, 'c', 'd', 't')
      )
      return !!u && !s.blocked[u.username] && !known(s, u.username)
    },
    run: ({ acct, member }) => {
      if (member) acct.store.getState().askAddFriends([member.username])
    },
  },
  {
    id: 'friend_remove',
    title: 'Remove friend',
    icon: UserMinus,
    danger: true,
    ...onMember,
    order: 470,
    available: ctx => {
      const u = someoneElse(ctx.s, person(ctx, 'friend'))
      return !!u && isFriend(ctx.s, u.username)
    },
    run: ({ acct, member }) => {
      if (member) acct.store.getState().askRemoveFriend(member)
    },
  },
  {
    id: 'request_accept',
    title: 'Accept',
    icon: Check,
    ...onRequest,
    order: 470,
    orderFor: ctx => (ctx.target.kind === 'p2p_contact' ? 90 : 470),
    available: ctx => {
      if (ctx.target.kind === 'p2p_contact') return peerRequest(ctx) !== null
      const u = someoneElse(ctx.s, person(ctx, 'request'))
      return !!u && asking(ctx.s, u.username, true)
    },
    run: ctx => {
      const peer = peerRequest(ctx)
      if (peer) return void peer.app.p2p.accept(peer.ik)
      if (ctx.member) void ctx.acct.store.getState().acceptFriend(ctx.member)
    },
  },
  {
    id: 'request_deny',
    title: 'Deny',
    icon: X,
    ...onRequest,
    order: 471,
    orderFor: ctx => (ctx.target.kind === 'p2p_contact' ? 91 : 471),
    available: ctx => {
      if (ctx.target.kind === 'p2p_contact') return peerRequest(ctx) !== null
      const u = someoneElse(ctx.s, person(ctx, 'request'))
      return !!u && asking(ctx.s, u.username, true)
    },
    run: ctx => {
      const peer = peerRequest(ctx)
      if (peer) return void peer.app.p2p.ignore(peer.ik)
      if (ctx.member) void ctx.acct.store.getState().denyFriend(ctx.member.username)
    },
  },
  {
    id: 'request_cancel',
    title: 'Cancel request',
    icon: X,
    ...onMember,
    order: 470,
    available: ctx => {
      const u = someoneElse(ctx.s, person(ctx, 'request'))
      return !!u && asking(ctx.s, u.username, false)
    },
    run: ({ acct, member }) => {
      if (member) void acct.store.getState().cancelFriendRequest(member.username)
    },
  },
  {
    id: 'member_block',
    title: 'Block',
    icon: UserX,
    danger: true,
    ...onMember,
    targets: ['member', 'dm', 'message', 'p2p_contact'],
    order: 480,
    orderFor: ctx => (ctx.target.kind === 'p2p_contact' ? 800 : inThread(ctx) ? 530 : 480),
    available: ctx => {
      if (ctx.target.kind === 'p2p_contact') {
        const peer = peerContact(ctx)
        return !!peer && peer.c.state !== 'blocked'
      }
      return blockable(ctx) === false
    },
    run: ctx => {
      const peer = peerContact(ctx)
      if (!peer) {
        if (ctx.member) ctx.acct.store.getState().askBlock(ctx.member)
        return
      }
      const { app, c } = peer
      ctx.acct.store.getState().askConfirm({
        title: `Block ${ctx.s.streamer ? 'this contact' : displayName(c)}?`,
        body: 'They can no longer reach you over P2P. You can remove the block later.',
        confirm: 'Block',
        action: app.inIdentity(() => void app.p2p.block(c.ik)),
      })
    },
  },
  {
    id: 'member_unblock',
    title: 'Unblock',
    icon: UserCheck,
    ...onMember,
    targets: ['member', 'dm', 'message'],
    order: 480,
    orderFor: ctx => (inThread(ctx) ? 530 : 480),
    available: ctx => blockable(ctx) === true,
    run: ({ acct, member }) => {
      if (member) void acct.store.getState().unblockUser(member.username, member.display_name)
    },
  },
  {
    id: 'member_copy_id',
    title: 'Copy User ID',
    label: ctx => unnamed(peerMember(ctx)?.id.label ?? 'Copy User ID'),
    icon: AtSign,
    ...onModerated,
    order: 940,
    available: ctx =>
      ctx.target.kind === 'p2p_member'
        ? peerMember(ctx) !== null
        : ctx.target.kind === 'message'
          ? copiesAll(ctx) && !isWebhookMessage(ctx.target.message)
          : signedIn(ctx.s) && person(ctx, 'list', 'interacted', 'friend') !== null,
    run: ctx => {
      const text = peerMember(ctx)?.id.text ?? ctx.member?.username
      if (text) void copyText(text)
    },
  },
]
