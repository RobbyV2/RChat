import { client } from '../client/client'
// A person's menu: a member row, someone who interacted, a friend or request row, a sidebar DM's
// other person, and a message's author.

import { askKick, openBan, openReport, openTimeout } from '../place/moderation'
import { HostedServer } from '../place/place'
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
import { isWebhookAuthor, isWebhookMessage } from '../webhooks'
import { ctxFor, markedLabelsOf } from './ctx'
import { signedIn } from './global'
import { itemFor } from './menu'
import { copiesAll } from './message'
import { noLongerAvailable } from './registry'
import type { Action, ActionCtx, MemberWhere } from './types'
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
  u && signedIn(s) && !isWebhookAuthor(u.username) && u.username !== s.me?.username ? u : null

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

const moderates = (perm: bigint) => (ctx: ActionCtx) =>
  may(ctx, perm, seat => !seat.self && !seat.left && seat.over)

// Runs `f` on the member a moderation row is about.
const onSeat = (f: (seat: Seat, ctx: ActionCtx) => void) => (ctx: ActionCtx) => {
  const seat = seatOf(ctx)
  if (seat) f(seat, ctx)
}

const timeOut = onSeat(({ server, user }, ctx) =>
  openTimeout(HostedServer.open(ctx.acct, server), user.username, userRef(user))
)

const openProfileReset = onSeat(({ server, user }, ctx) =>
  ctx.acct.store.getState().openDialog({ kind: 'profile_reset', server, user: userRef(user) })
)

// Someone else's server profile, for a moderator who can reset it while the server shows them.
const resetsProfiles = (ctx: ActionCtx) => {
  const seat = seatOf(ctx)
  return !!seat && moderates(Perm.ManageProfiles)(ctx) && profilesShown(ctx.s, seat.server)
}

const timedOut = (ctx: ActionCtx) => {
  const seat = seatOf(ctx)
  return !!seat && memberTimeout(ctx.s, seat.server, seat.user.username) !== null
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

export const memberActions: Action[] = [
  {
    id: 'member_dm',
    title: 'Direct Message',
    icon: MessageCircle,
    ...onMemberOrAuthor,
    order: 200,
    available: ctx =>
      signedIn(ctx.s) && (person(ctx, 'list', 'interacted') ?? author(ctx, 'c', 'd')) !== null,
    run: ({ acct, member }) => {
      if (member) void acct.store.getState().startDm(member.username)
    },
  },
  {
    id: 'friend_message',
    title: 'Message',
    icon: MessageCircle,
    ...onMember,
    order: 200,
    available: ctx => {
      const u = someoneElse(ctx.s, person(ctx, 'friend'))
      return !!u && isFriend(ctx.s, u.username)
    },
    run: ({ acct, member }) => {
      if (member) messageFriend(member, acct)
    },
  },
  {
    id: 'member_profile_self',
    title: 'Edit server profile',
    icon: IdCard,
    ...onMemberOrAuthor,
    order: 210,
    available: ctx => {
      const seat = seatOf(ctx)
      return !!seat && seat.self && mayEditProfile(ctx.s, seat.server)
    },
    run: onSeat(({ server }, ctx) =>
      ctx.acct.store.getState().openDialog({ kind: 'server_profile', server })
    ),
  },
  {
    id: 'member_kick',
    title: 'Kick',
    danger: true,
    ...onMemberOrAuthor,
    order: 400,
    available: moderates(Perm.Kick),
    run: onSeat(({ server, user }, ctx) =>
      askKick(HostedServer.open(ctx.acct, server), user.username)
    ),
  },
  {
    id: 'member_send_to_waiting_room',
    title: 'Send to the Waiting Room',
    danger: true,
    ...onMemberOrAuthor,
    order: 401,
    available: ctx => ctx.s.settings.server_onboarding !== false && moderates(Perm.Kick)(ctx),
    run: onSeat(({ server, user }, ctx) => {
      const here = featureAt(onboardingFeature, HostedServer.open(ctx.acct, server))
      if (isUnsupported(here)) return
      ctx.acct.store.getState().askConfirm({
        title: 'Send to the Waiting Room',
        body: 'They keep their roles but can only read until a moderator lets them in again.',
        confirm: 'Send',
        action: () => void here.waiting.hold(user.username),
      })
    }),
  },
  {
    id: 'member_revoke_invites',
    title: 'Revoke Their Invites',
    danger: true,
    ...onMemberOrAuthor,
    order: 407,
    available: moderates(Perm.ManageInvites),
    run: onSeat(({ server, user }, ctx) => {
      const here = featureAt(invitesFeature, HostedServer.open(ctx.acct, server))
      if (isUnsupported(here)) return
      ctx.acct.store.getState().askConfirm({
        title: 'Revoke Their Invites',
        body: 'Revoke every invite link of theirs here? Nobody can join with them after that.',
        confirm: 'Revoke all',
        action: () => void here.revokeAll(user.username),
      })
    }),
  },
  {
    id: 'member_report',
    title: 'Report Member',
    icon: Flag,
    ...onMemberOrAuthor,
    order: 405,
    available: ctx => {
      const seat = seatOf(ctx)
      return !!seat && !seat.self && !ctx.s.guest && ctx.s.settings.server_reports
    },
    run: onSeat(({ server, user }, ctx) =>
      openReport(HostedServer.open(ctx.acct, server), { kind: 'member', who: user.username })
    ),
  },
  {
    id: 'member_ban',
    title: 'Ban from server',
    danger: true,
    ...onMemberOrAuthor,
    order: 410,
    available: moderates(Perm.BanMembers),
    run: onSeat(({ server, user }, ctx) =>
      openBan(HostedServer.open(ctx.acct, server), user.username)
    ),
  },
  {
    id: 'member_timeout',
    title: 'Time Out',
    label: ctx => unnamed(timedOut(ctx) ? 'Change Timeout' : 'Time Out'),
    danger: true,
    dangerFor: ctx => !timedOut(ctx),
    ...onMemberOrAuthor,
    order: 420,
    available: moderates(Perm.TimeoutMembers),
    menuRun: timeOut,
    run: timeOut,
  },
  {
    id: 'member_timeout_remove',
    title: 'Remove Timeout',
    ...onMemberOrAuthor,
    order: 430,
    available: ctx => moderates(Perm.TimeoutMembers)(ctx) && timedOut(ctx),
    run: onSeat(
      ({ server, user }, ctx) => void ctx.acct.store.getState().removeTimeout(server, user.username)
    ),
  },
  {
    id: 'member_profile_reset',
    title: 'Reset server profile',
    icon: Eraser,
    danger: true,
    ...onMemberOrAuthor,
    order: 432,
    available: resetsProfiles,
    menuRun: openProfileReset,
    run: openProfileReset,
  },
  {
    id: 'member_profile_unlock',
    title: 'Unlock server profile',
    icon: LockOpen,
    ...onMemberOrAuthor,
    order: 434,
    available: ctx => {
      const seat = seatOf(ctx)
      return (
        !!seat && resetsProfiles(ctx) && profileLockedFor(ctx.s, seat.server, seat.user.username)
      )
    },
    run: onSeat(
      ({ server, user }, ctx) =>
        void ctx.acct.store.getState().unlockMemberProfile(server, user.username)
    ),
  },
  {
    id: 'member_revoke_admin',
    title: 'Revoke Admin',
    danger: true,
    ...onMemberOrAuthor,
    order: 440,
    available: ctx =>
      may(
        ctx,
        Perm.ManageAdmins,
        seat =>
          notOwnMessage(seat) &&
          !!seat.row?.is_admin &&
          canRevoke(
            seat.perms,
            seat.siteAdmin,
            seat.row.perms,
            rolePerms(seat.row, ctx.s.servers[seat.server]?.roles ?? [])
          )
      ),
    run: onSeat(({ server, user }, ctx) =>
      ctx.acct.store.menu.revokeAdminFor(server, user.username)
    ),
  },
  {
    id: 'member_promote_admin',
    title: 'Promote to Admin',
    ...onMemberOrAuthor,
    order: 440,
    available: ctx =>
      may(
        ctx,
        Perm.ManageAdmins,
        seat => notOwnMessage(seat) && !seat.row?.is_admin && canPromote(seat.perms, seat.siteAdmin)
      ),
    run: onSeat(
      ({ server, user }, ctx) => void ctx.acct.store.getState().grantAdmin(server, user.username)
    ),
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
    ...onMemberOrAuthor,
    order: 460,
    args: [{ kind: 'choice', name: 'role', prompt: 'Role', choices: roleChoices }],
    available: ctx => roleChoices(ctx).length > 0,
    run: (ctx, { role }) => {
      const seat = seatOf(ctx)
      const pick = /^([+-])(\d+)$/.exec(role ?? '')
      if (!seat || seat.left || !pick || !roleChoices(ctx).some(c => c.value === role)) {
        noLongerAvailable(ctx)
        return
      }
      const { server, user } = seat
      const id = Number(pick[2])
      void (pick[1] === '-'
        ? ctx.s.unassignRole(server, id, user.username)
        : ctx.s.assignRole(server, id, user.username))
    },
  },
  {
    id: 'member_friend_add',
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
    ...onMember,
    order: 470,
    available: ctx => {
      const u = someoneElse(ctx.s, person(ctx, 'request'))
      return !!u && asking(ctx.s, u.username, true)
    },
    run: ({ acct, member }) => {
      if (member) void acct.store.getState().acceptFriend(member)
    },
  },
  {
    id: 'request_deny',
    title: 'Deny',
    icon: X,
    ...onMember,
    order: 471,
    available: ctx => {
      const u = someoneElse(ctx.s, person(ctx, 'request'))
      return !!u && asking(ctx.s, u.username, true)
    },
    run: ({ acct, member }) => {
      if (member) void acct.store.getState().denyFriend(member.username)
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
    targets: ['member', 'dm', 'message'],
    order: 480,
    orderFor: ctx => (inThread(ctx) ? 530 : 480),
    available: ctx => blockable(ctx) === false,
    run: ({ acct, member }) => {
      if (member) acct.store.getState().askBlock(member)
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
    icon: AtSign,
    ...onMemberOrAuthor,
    order: 940,
    available: ctx =>
      ctx.target.kind === 'message'
        ? copiesAll(ctx) && !isWebhookMessage(ctx.target.message)
        : signedIn(ctx.s) && person(ctx, 'list', 'interacted', 'friend') !== null,
    run: ({ member }) => {
      if (member) void copyText(member.username)
    },
  },
]
