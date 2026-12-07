// The menus of a P2P server: its rail tile and header, a P2P rail folder, its channels, its
// members and its roles.

import { askKick, openBan, openReport, openTimeout } from '../place/moderation'
import { P2pRoom } from '../place/place'
import { featureAt, isUnsupported } from '../place/feature'
import { webhooks as webhooksFeature, type HookRow } from '../place/webhooks'
import { outgoingWebhooks as outgoingFeature, type OutRow } from '../place/outgoing_webhooks'
import { invites as invitesFeature } from '../place/invites'
import { onboarding as onboardingFeature } from '../place/onboarding'

import {
  Bot,
  Copy,
  Crown,
  Eraser,
  Flag,
  Globe,
  GlobeLock,
  KeyRound,
  Link2,
  LockOpen,
  Mic,
  MicOff,
  PhoneOff,
  Send,
  ShieldCheck,
  ShieldMinus,
  ShieldPlus,
  Trash2,
  UserCheck,
  Webhook,
} from 'lucide-react'

import { TRANSFER_CO_OWNERS_TEXT, transferText, WITHDRAW_TEXT } from '../p2p/flows'
import { mayTakeRole } from '../p2p/roles'
import { ownsP2pServer, type MemberView, type RoleView, type ServerView } from '../p2p/server/types'
import { P } from '../p2p/state'
import { guestIdOf } from '../p2p/voice_guests'
import { peerTimeout } from '../timeouts'
import { copyText } from '../clipboard'
import { NOT_PUBLISHED_TEXT, PUBLISH_WARNING } from '../p2p/bridge_label'
import { maskOf } from '../store'
import type { ConfirmRequest } from '../store_types'
import type { Action, ActionCtx, ArgChoice } from './types'
import { labelsOf, markedLabelsOf } from './ctx'
import { identityActions } from './identity'
import { instanceAddress, unnamed, labelWith, p2pName, type Label, type Said } from '../names'
export const peerServer = identityActions(identity => {
  const can = (v: ServerView, bit: number) => v.me === 'join' && (v.perms & bit) !== 0

  const me = () => identity().useP2p.getState().me

  const who = (name: string, acct = identity().owner) =>
    acct.store.getState().streamer ? 'this member' : name

  const serverOf = ({ target }: ActionCtx) => (target.kind === 'p2p_server' ? target : null)
  const memberOf = ({ target }: ActionCtx) => (target.kind === 'p2p_member' ? target : null)

  // Withdrawing an invite: the inviter, or a moderator who may kick.
  const withdrawRequest = (v: ServerView, m: MemberView): ConfirmRequest => ({
    title: 'Withdraw Invite',
    body: WITHDRAW_TEXT,
    confirm: 'Withdraw',
    action: identity().inIdentity(() => void identity().p2pServer.withdraw(v.id, m.ik)),
  })

  // The member takes the new copy; every other owner must approve.
  const transferRequest = (
    v: ServerView,
    m: MemberView,
    acct = identity().owner
  ): ConfirmRequest => ({
    title: 'Transfer Ownership',
    body: `${transferText(who(m.name, acct))}${v.owners.length > 1 ? ` ${TRANSFER_CO_OWNERS_TEXT}` : ''}`,
    confirm: 'Transfer',
    action: identity().inIdentity(() => void identity().p2pServer.transfer(v.id, m.ik)),
  })

  // Removing a server we are no longer in, with everything of it, from this device.
  const confirmForget = (v: ServerView, acct = identity().owner) =>
    acct.store.getState().askConfirm({
      title: 'Remove Server',
      body: `Remove ${acct.store.getState().streamer ? 'this server' : v.name} and everything of it from this device? You aren't a member any more, so it can't come back.`,
      confirm: 'Remove',
      action: identity().inIdentity(() => void identity().p2pServer.forget(v.id)),
    })

  // Role names in our own server are our own text, never masked.
  const roleMask = (v: ServerView, acct = identity().owner) =>
    maskOf(acct.store.getState(), ownsP2pServer(v, me()))

  // Whether we may give `r` to `m` (assign): Manage roles, ranked above the role and the
  // member.
  const mayGive = (v: ServerView, m: MemberView, r: RoleView) =>
    can(v, P.ManageRoles) && r.below && m.m === 'join' && m.ik !== me() && m.below && !m.owner

  // Taking a role; one's own asks first (nobody can give themselves a role back).
  const takeRole = (v: ServerView, m: MemberView, r: RoleView, acct = identity().owner) => {
    if (m.ik !== me()) return void identity().p2pServer.revokeRole(v.id, m.ik, r.id)
    acct.store.getState().askConfirm({
      title: 'Remove Role',
      body: `Remove ${roleMask(v, acct)(r.name)} from yourself? You can't give it back to yourself.`,
      confirm: 'Remove',
      action: identity().inIdentity(() => void identity().p2pServer.revokeRole(v.id, m.ik, r.id)),
    })
  }

  // A member's roles we may give or take, checked where they hold them.
  const roleChoices = (ctx: ActionCtx): ArgChoice[] => {
    const t = memberOf(ctx)
    if (!t || t.m.m !== 'join') return []
    const { v, m } = t
    const say = markedLabelsOf(ctx)
    const own = ownsP2pServer(v, me())
    return v.roles.flatMap(r => {
      const holds = m.roles.includes(r.id)
      if (holds ? !mayTakeRole(v, m, r, me()) : !mayGive(v, m, r)) return []
      return [
        { value: r.id, label: say.covered(r.name, 'this role', own), name: true, checked: holds },
      ]
    })
  }

  const onServer = { scope: 'p2p', targets: ['p2p_server'] } as const
  const onMember = { scope: 'p2p', targets: ['p2p_member'] } as const

  const serverActions: Action[] = [
    {
      id: 'p2p_server_automations_device',
      title: 'Run automations on this device',
      keywords: ['automations', 'runner', 'device'],
      icon: Bot,
      ...onServer,
      order: 212,
      available: ctx => {
        const t = serverOf(ctx)
        return !!t && t.v.me === 'join' && (ownsP2pServer(t.v, me()) || can(t.v, P.ManageRoles))
      },
      run: ctx => {
        const t = serverOf(ctx)
        if (t) identity().p2p.openDialog({ kind: 'automation_device', room: t.v.id })
      },
    },
    {
      id: 'p2p_server_publish',
      title: 'Publish on this site',
      keywords: ['bridge', 'guests', 'widget', 'public'],
      icon: Globe,
      ...onServer,
      order: 220,
      label: ctx => {
        const say = labelsOf(ctx)
        const host = identity().useP2p.getState().bridge?.host
        return host
          ? say.line(
              'Publish on this site',
              () => labelWith`${unnamed('Publish on')} ${say(instanceAddress(host))}`
            )
          : unnamed('Publish on this site')
      },
      available: ctx => {
        const t = serverOf(ctx)
        const bridge = identity().useP2p.getState().bridge
        return !!t && !!bridge && can(t.v, P.ManageServer) && !t.v.bridgesIn.includes(bridge.ik)
      },
      disabled: () => identity().useP2p.getState().bridge?.full === true,
      run: ctx => {
        const t = serverOf(ctx)
        if (!t) return
        const app = identity()
        ctx.acct.store.getState().askConfirm({
          title: 'Publish Server',
          body: PUBLISH_WARNING,
          confirm: 'Publish',
          action: app.inIdentity(() => {
            void app.p2pBridge.publish(t.v.id).then(failed => {
              app.p2pHost.toast(failed ?? 'Published')
            })
          }),
        })
      },
    },
    {
      id: 'p2p_server_unpublish',
      title: 'Stop publishing',
      keywords: ['bridge', 'guests', 'widget', 'public'],
      icon: GlobeLock,
      danger: true,
      ...onServer,
      order: 221,
      available: ctx => {
        const t = serverOf(ctx)
        const bridge = identity().useP2p.getState().bridge
        return !!t && !!bridge && can(t.v, P.ManageServer) && t.v.bridgesIn.includes(bridge.ik)
      },
      run: ctx => {
        const t = serverOf(ctx)
        if (!t) return
        const app = identity()
        ctx.acct.store.getState().askConfirm({
          title: 'Stop publishing',
          body: 'The bridge leaves this server and deletes what it kept. Guests and frames stop working.',
          confirm: 'Stop publishing',
          action: app.inIdentity(() => {
            void app.p2pBridge.unpublish(t.v.id).then(failed => {
              if (failed) app.p2pHost.toast(failed)
            })
          }),
        })
      },
    },
    {
      id: 'p2p_server_copy_public_link',
      title: 'Copy public link',
      keywords: ['bridge', 'guests', 'share'],
      icon: Link2,
      ...onServer,
      order: 222,
      available: ctx => {
        const t = serverOf(ctx)
        const bridge = identity().useP2p.getState().bridge
        return !!t && !!bridge && t.v.me === 'join' && t.v.bridgesIn.includes(bridge.ik)
      },
      run: async ctx => {
        const t = serverOf(ctx)
        if (!t) return
        const app = identity()
        const link = await app.p2pBridge.publicLink(t.v.id)
        if (link) await copyText(link, 'Copied', ctx.acct)
        else app.p2pHost.toast(NOT_PUBLISHED_TEXT)
      },
    },
    {
      id: 'p2p_server_remove',
      title: 'Remove from this device',
      danger: true,
      ...onServer,
      order: 950,
      available: ctx => {
        const t = serverOf(ctx)
        return !!t && t.v.me !== 'join' && t.v.me !== 'invite'
      },
      run: ctx => {
        const t = serverOf(ctx)
        if (t) confirmForget(t.v, ctx.acct)
      },
    },
  ]

  const contactOf = (ctx: ActionCtx) => {
    const t = memberOf(ctx)
    return t
      ? identity()
          .useP2p.getState()
          .contacts.find(c => c.ik === t.m.ik)
      : undefined
  }

  // Kick and ban need the right bit and a member ranked below us who isn't us.
  const actsOn = (ctx: ActionCtx, bit: number) => {
    const t = memberOf(ctx)
    return t && can(t.v, bit) && t.m.below && t.m.ik !== me() ? t : null
  }

  // A member whose profile here we may reset, while the server shows profiles.
  const resetsProfile = (ctx: ActionCtx) => {
    const t = memberOf(ctx)
    return t && t.m.resetProfile && t.v.profiles !== 'off' && !t.v.upgraded ? t : null
  }

  // A joined member below us we may time out, in a room whose rules read timeouts.
  const timesOut = (ctx: ActionCtx) => {
    const t = actsOn(ctx, P.TimeoutMembers)
    return t && t.v.timeouts === true && t.m.m === 'join' && !t.m.owner ? t : null
  }
  const timedOut = (ctx: ActionCtx) => peerTimeout(memberOf(ctx)?.m) !== null
  const timeOut = (ctx: ActionCtx) => {
    const t = memberOf(ctx)
    if (t) openTimeout(P2pRoom.open(identity(), t.v.id), t.m.ik)
  }

  const named = <const V extends string, const A extends string>(
    ctx: ActionCtx,
    verb: Said<V>,
    alone: Said<A>
  ): Label => {
    const t = memberOf(ctx)
    const say = labelsOf(ctx)
    return t
      ? say.line(alone, () => labelWith`${unnamed(verb)} ${say(p2pName(t.m.name))}`)
      : unnamed(alone)
  }

  const memberActions: Action[] = [
    {
      id: 'p2p_member_message',
      title: 'Message',
      ...onMember,
      order: 100,
      available: ctx => contactOf(ctx)?.state === 'mutual',
      run: ctx => {
        const t = memberOf(ctx)
        if (!t) return
        identity().p2p.openHome()
        void identity().p2pDm.openDm(t.m.ik)
      },
    },
    {
      id: 'p2p_member_contact',
      title: 'Contact details',
      ...onMember,
      order: 110,
      available: ctx => contactOf(ctx) !== undefined,
      run: ctx => {
        const t = memberOf(ctx)
        if (t) identity().p2p.openDialog({ kind: 'contact', ik: t.m.ik })
      },
    },
    {
      id: 'p2p_member_roles',
      title: 'Roles',
      ...onMember,
      order: 200,
      args: [{ kind: 'choice', name: 'role', prompt: 'Roles', choices: roleChoices }],
      available: ctx => roleChoices(ctx).length > 0,
      run: (ctx, { role }) => {
        const t = memberOf(ctx)
        const r = t?.v.roles.find(x => x.id === role)
        if (!t || !r) return
        if (t.m.roles.includes(r.id)) takeRole(t.v, t.m, r, ctx.acct)
        else void identity().p2pServer.assignRole(t.v.id, t.m.ik, r.id)
      },
    },
    {
      id: 'p2p_member_send_to_waiting_room',
      title: 'Send to the Waiting Room',
      danger: true,
      ...onMember,
      order: 401,
      available: ctx => actsOn(ctx, P.ManageRoles)?.m.m === 'join',
      run: ctx => {
        const t = memberOf(ctx)
        if (!t) return
        const here = featureAt(onboardingFeature, P2pRoom.open(identity(), t.v.id))
        if (isUnsupported(here)) return
        ctx.acct.store.getState().askConfirm({
          title: 'Send to the Waiting Room',
          body: 'This takes the Member role from them. Only a Let in gives it back.',
          confirm: 'Send',
          action: () => void here.waiting.hold(t.m.ik),
        })
      },
    },
    {
      id: 'p2p_member_kick',
      title: 'Kick Member',
      label: ctx => named(ctx, 'Kick', 'Kick Member'),
      name: true,
      danger: true,
      ...onMember,
      order: 400,
      available: ctx => actsOn(ctx, P.Kick)?.m.m === 'join',
      run: ctx => {
        const t = memberOf(ctx)
        if (t) askKick(P2pRoom.open(identity(), t.v.id), t.m.ik)
      },
    },
    {
      id: 'p2p_member_profile_reset',
      title: 'Reset Server Profile',
      icon: Eraser,
      danger: true,
      ...onMember,
      order: 402,
      available: ctx => resetsProfile(ctx) !== null,
      run: ctx => {
        const t = resetsProfile(ctx)
        if (t) identity().p2p.openDialog({ kind: 'profile_reset', room: t.v.id, ik: t.m.ik })
      },
    },
    {
      id: 'p2p_member_profile_unlock',
      title: 'Unlock Server Profile',
      icon: LockOpen,
      ...onMember,
      order: 404,
      available: ctx => resetsProfile(ctx)?.m.profileLocked === true,
      run: ctx => {
        const t = resetsProfile(ctx)
        if (t) void identity().p2pServer.unlockProfile(t.v.id, t.m.ik)
      },
    },
    {
      id: 'p2p_member_withdraw',
      title: 'Withdraw Invite',
      label: ctx => named(ctx, 'Withdraw invite of', 'Withdraw Invite'),
      name: true,
      danger: true,
      ...onMember,
      order: 410,
      available: ctx => {
        const t = memberOf(ctx)
        return !!t && t.m.m === 'invite' && t.m.ik !== me() && (can(t.v, P.Kick) || t.m.myInvite)
      },
      run: ctx => {
        const t = memberOf(ctx)
        if (t) ctx.acct.store.getState().askConfirm(withdrawRequest(t.v, t.m))
      },
    },
    {
      id: 'p2p_member_transfer',
      title: 'Transfer Ownership',
      icon: Crown,
      danger: true,
      ...onMember,
      order: 420,
      available: ctx => {
        const t = memberOf(ctx)
        const self = me()
        return (
          !!t &&
          !!self &&
          t.v.owners.includes(self) &&
          t.v.me === 'join' &&
          t.m.m === 'join' &&
          t.m.ik !== self &&
          !t.v.upgraded
        )
      },
      run: ctx => {
        const t = memberOf(ctx)
        if (t) ctx.acct.store.getState().askConfirm(transferRequest(t.v, t.m, ctx.acct))
      },
    },
    {
      id: 'p2p_member_make_admin',
      title: 'Make Admin',
      icon: ShieldPlus,
      ...onMember,
      order: 421,
      available: ctx => memberOf(ctx)?.m.adminActs?.appoint === true,
      run: ctx => {
        const t = memberOf(ctx)
        if (t) identity().p2p.openDialog({ kind: 'admin', room: t.v.id, ik: t.m.ik })
      },
    },
    {
      id: 'p2p_member_admin_perms',
      title: 'Admin Permissions',
      icon: ShieldCheck,
      ...onMember,
      order: 422,
      available: ctx => memberOf(ctx)?.m.adminActs?.set === true,
      run: ctx => {
        const t = memberOf(ctx)
        if (t) identity().p2p.openDialog({ kind: 'admin', room: t.v.id, ik: t.m.ik })
      },
    },
    {
      id: 'p2p_member_revoke_admin',
      title: 'Revoke Admin',
      icon: ShieldMinus,
      danger: true,
      ...onMember,
      order: 423,
      available: ctx => memberOf(ctx)?.m.adminActs?.revoke === true,
      run: ctx => {
        const t = memberOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'Revoke Admin',
          body: `Take admin away from ${who(t.m.name, ctx.acct)}? They keep their roles.`,
          confirm: 'Revoke',
          action: identity().inIdentity(() => {
            void identity().p2pServer.setAdmin(t.v.id, t.m.ik, null)
          }),
        })
      },
    },
    {
      id: 'p2p_member_revoke_invites',
      title: 'Revoke Their Invites',
      danger: true,
      ...onMember,
      order: 427,
      available: ctx => !!actsOn(ctx, P.ManageServer),
      run: ctx => {
        const t = actsOn(ctx, P.ManageServer)
        if (!t) return
        const here = featureAt(invitesFeature, P2pRoom.open(identity(), t.v.id))
        if (isUnsupported(here)) return
        ctx.acct.store.getState().askConfirm({
          title: 'Revoke Their Invites',
          body: 'Revoke every invite code of theirs here? Nobody can join with them after that.',
          confirm: 'Revoke all',
          action: () => void here.revokeAll(t.m.ik),
        })
      },
    },
    {
      id: 'p2p_member_report',
      title: 'Report Member',
      icon: Flag,
      ...onMember,
      order: 425,
      available: ctx => {
        const t = memberOf(ctx)
        return !!t && t.v.me === 'join' && t.m.ik !== me()
      },
      run: ctx => {
        const t = memberOf(ctx)
        if (t) openReport(P2pRoom.open(identity(), t.v.id), { kind: 'member', who: t.m.ik })
      },
    },
    {
      id: 'p2p_member_ban',
      title: 'Ban Member',
      label: ctx => named(ctx, 'Ban', 'Ban Member'),
      name: true,
      danger: true,
      ...onMember,
      order: 430,
      available: ctx => {
        const t = actsOn(ctx, P.Ban)
        return !!t && t.m.m !== 'ban'
      },
      run: ctx => {
        const t = memberOf(ctx)
        if (t) openBan(P2pRoom.open(identity(), t.v.id), t.m.ik)
      },
    },
    {
      id: 'p2p_member_timeout',
      title: 'Time Out',
      label: ctx => unnamed(timedOut(ctx) ? 'Change Timeout' : 'Time Out'),
      danger: true,
      dangerFor: ctx => !timedOut(ctx),
      ...onMember,
      order: 440,
      available: ctx => timesOut(ctx) !== null,
      menuRun: timeOut,
      run: timeOut,
    },
    {
      id: 'p2p_member_untimeout',
      title: 'Remove Timeout',
      ...onMember,
      order: 450,
      available: ctx => timesOut(ctx) !== null && timedOut(ctx),
      run: ctx => {
        const t = memberOf(ctx)
        if (t) void identity().p2pServer.untimeout(t.v.id, t.m.ik)
      },
    },
    {
      id: 'p2p_member_copy_key',
      title: 'Copy Identity Key',
      ...onMember,
      order: 800,
      available: ctx => memberOf(ctx) !== null,
      run: ctx => {
        const t = memberOf(ctx)
        if (t) void copyText(t.m.ik)
      },
    },
  ]

  // A room's incoming webhooks: who manages them opens the list from the server or a text
  // channel, and each row of the list has its menu.
  const hooksAt = (ctx: ActionCtx) => {
    const t = ctx.target
    const v = t.kind === 'p2p_server' || t.kind === 'p2p_channel' ? t.v : null
    if (!v || !v.hooksManaged || v.readOnly) return null
    return t.kind === 'p2p_channel' && t.ch.kind === 'voice' ? null : v
  }
  const hookOf = (ctx: ActionCtx) => {
    const t = ctx.target
    if (t.kind !== 'p2p_webhook' || !t.v.hooksManaged || t.v.readOnly) return null
    const hooks = featureAt(webhooksFeature, P2pRoom.open(identity(), t.v.id))
    if (isUnsupported(hooks)) return null
    const row: HookRow = {
      key: t.hook.id,
      name: t.hook.name,
      owner: null,
      channel: t.hook.ch,
      avatar: { kind: t.hook.av ? 'color' : 'identicon', color: t.hook.av ?? null },
      seed: `@webhook:${t.hook.id}`,
      lastUsed: undefined,
      by: null,
      follow: null,
      mine: t.hook.keeper === me(),
      pending: 0,
    }
    return { hooks, row }
  }
  const hookFailed = (ctx: ActionCtx) => (e: unknown) =>
    ctx.acct.store.getState().setError(e instanceof Error ? e.message : String(e))
  const onHook = { scope: 'p2p', targets: ['p2p_webhook'] } as const

  const webhookActions: Action[] = [
    {
      id: 'p2p_channel_webhooks',
      title: 'Webhooks',
      icon: Webhook,
      scope: 'p2p',
      targets: ['p2p_server', 'p2p_channel'],
      keywords: ['integrations', 'bots'],
      order: 212,
      available: ctx => hooksAt(ctx) !== null,
      run: ctx => {
        const v = hooksAt(ctx)
        if (v) identity().p2p.openDialog({ kind: 'server_settings', room: v.id, tab: 'webhooks' })
      },
    },
    {
      id: 'p2p_webhook_copy_url',
      title: 'Copy URL',
      icon: Copy,
      ...onHook,
      order: 100,
      available: ctx => {
        const t = hookOf(ctx)
        return !!t && t.hooks.heldUrl(t.row) !== null
      },
      run: ctx => {
        const t = hookOf(ctx)
        const url = t?.hooks.heldUrl(t.row)
        if (url) void copyText(url, 'Copied', ctx.acct)
      },
    },
    {
      id: 'p2p_webhook_rotate',
      title: 'New URL',
      icon: KeyRound,
      ...onHook,
      order: 110,
      available: ctx => hookOf(ctx)?.row.mine === true,
      run: ctx => {
        const t = hookOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'New webhook URL',
          body: `Make a new URL for ${t.row.name}? The current URL stops working right away.`,
          confirm: 'Make new URL',
          action: identity().inIdentity(() => void t.hooks.newUrl(t.row).catch(hookFailed(ctx))),
        })
      },
    },
    {
      id: 'p2p_webhook_test',
      title: 'Send Test Message',
      icon: Send,
      ...onHook,
      order: 120,
      available: ctx => {
        const t = hookOf(ctx)
        return !!t && t.row.mine && t.hooks.test !== null
      },
      run: ctx => {
        const t = hookOf(ctx)
        if (t) void t.hooks.test?.(t.row).catch(hookFailed(ctx))
      },
    },
    {
      id: 'p2p_webhook_take_over',
      title: 'Take Over',
      icon: UserCheck,
      ...onHook,
      order: 130,
      available: ctx => {
        const t = hookOf(ctx)
        return !!t && !t.row.mine && t.hooks.takeOver !== null
      },
      run: ctx => {
        const t = hookOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'Take over webhook',
          body: `Take over ${t.row.name}? Your devices sign its posts from now on. It gets a new URL on your instance, and its current URL stops working.`,
          confirm: 'Take over',
          action: identity().inIdentity(
            () => void t.hooks.takeOver?.(t.row).catch(hookFailed(ctx))
          ),
        })
      },
    },
    {
      id: 'p2p_webhook_delete',
      title: 'Delete Webhook',
      icon: Trash2,
      danger: true,
      ...onHook,
      order: 200,
      available: ctx => hookOf(ctx) !== null,
      run: ctx => {
        const t = hookOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'Delete webhook',
          body: `Delete ${t.row.name}? Its URL stops working. Messages it posted stay.`,
          confirm: 'Delete',
          action: identity().inIdentity(() => void t.hooks.remove(t.row).catch(hookFailed(ctx))),
        })
      },
    },
  ]

  // The rows of a room's outgoing webhook list: what needs no form is in their menu.
  const outHookOf = (ctx: ActionCtx) => {
    const t = ctx.target
    if (t.kind !== 'p2p_out_webhook' || !t.v.hooksManaged || t.v.readOnly) return null
    const hooks = featureAt(outgoingFeature, P2pRoom.open(identity(), t.v.id))
    if (isUnsupported(hooks)) return null
    const mine = t.hook.keeper === me()
    const row: OutRow = {
      key: t.hook.id,
      name: t.hook.name,
      url: '',
      urlHidden: true,
      events: t.hook.events,
      creator: null,
      by: null,
      enabled: mine,
      disabledAt: null,
      disabledReason: null,
      mine,
      takesOver: !mine,
    }
    return { hooks, row }
  }
  const onOutHook = { scope: 'p2p', targets: ['p2p_out_webhook'] } as const

  const outWebhookActions: Action[] = [
    {
      id: 'p2p_out_webhook_test',
      title: 'Send Test Event',
      icon: Send,
      ...onOutHook,
      order: 100,
      available: ctx => outHookOf(ctx)?.row.mine === true,
      run: ctx => {
        const t = outHookOf(ctx)
        if (!t) return
        const queued = ctx.acct.lifetime.inSession(ctx.acct.store.getState().showToast)
        void t.hooks.test(t.row).then(() => queued('Test event queued'), hookFailed(ctx))
      },
    },
    {
      id: 'p2p_out_webhook_new_secret',
      title: 'New Secret',
      icon: KeyRound,
      ...onOutHook,
      order: 110,
      available: ctx => outHookOf(ctx)?.row.mine === true,
      run: ctx => {
        const t = outHookOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'New signing secret',
          body: `Make a new secret for ${t.row.name}? Requests are signed with it from now on.`,
          confirm: 'Make new secret',
          action: identity().inIdentity(
            () =>
              void t.hooks
                .newSecret(t.row)
                .then(
                  made => void copyText(made.value, 'Copied the new secret', ctx.acct),
                  hookFailed(ctx)
                )
          ),
        })
      },
    },
    {
      id: 'p2p_out_webhook_delete',
      title: 'Delete Outgoing Webhook',
      icon: Trash2,
      danger: true,
      ...onOutHook,
      order: 200,
      available: ctx => outHookOf(ctx) !== null,
      run: ctx => {
        const t = outHookOf(ctx)
        if (!t) return
        ctx.acct.store.getState().askConfirm({
          title: 'Delete outgoing webhook',
          body: `Delete ${t.row.name}? Pending deliveries are dropped.`,
          confirm: 'Delete',
          action: identity().inIdentity(() => void t.hooks.remove(t.row).catch(hookFailed(ctx))),
        })
      },
    },
  ]

  // A guest in the voice of a server we may moderate it in: Timeout members mutes it for
  // everyone, Kick takes it out of voice.
  const voiceGuestOf = (ctx: ActionCtx, bit: number) => {
    const t = ctx.target.kind === 'p2p_voice_guest' ? ctx.target : null
    const g = t ? guestIdOf(t.name) : null
    if (!t || g === null || !can(t.v, bit)) return null
    const users = Object.values(t.v.voice).flat()
    const seat = users.find(u => u.ik === t.name)
    return seat ? { room: t.v.id, g, hushed: seat.hushed === true } : null
  }
  const onVoiceGuest = { scope: 'p2p', targets: ['p2p_voice_guest'] } as const
  const toastWhy = (why: string | null | undefined) => {
    if (why) identity().p2pHost.toast(why)
  }
  const voiceGuestActions: Action[] = [
    {
      id: 'p2p_voice_guest_mute',
      title: 'Mute for everyone',
      subtitle: () => 'Stays muted for up to 24 hours',
      wrap: true,
      icon: MicOff,
      ...onVoiceGuest,
      order: 100,
      available: ctx => voiceGuestOf(ctx, P.TimeoutMembers)?.hushed === false,
      run: ctx => {
        const t = voiceGuestOf(ctx, P.TimeoutMembers)
        if (t) void identity().p2pServer.muteVoiceGuest(t.room, t.g, true).then(toastWhy)
      },
    },
    {
      id: 'p2p_voice_guest_unmute',
      title: 'Unmute for everyone',
      icon: Mic,
      ...onVoiceGuest,
      order: 100,
      available: ctx => voiceGuestOf(ctx, P.TimeoutMembers)?.hushed === true,
      run: ctx => {
        const t = voiceGuestOf(ctx, P.TimeoutMembers)
        if (t) void identity().p2pServer.muteVoiceGuest(t.room, t.g, false).then(toastWhy)
      },
    },
    {
      id: 'p2p_voice_guest_disconnect',
      title: 'Disconnect',
      subtitle: () => "Can't rejoin voice here for 10 minutes",
      wrap: true,
      danger: true,
      icon: PhoneOff,
      ...onVoiceGuest,
      order: 110,
      available: ctx => voiceGuestOf(ctx, P.Kick) !== null,
      run: ctx => {
        const t = voiceGuestOf(ctx, P.Kick)
        if (t) void identity().p2pServer.disconnectVoiceGuest(t.room, t.g).then(toastWhy)
      },
    },
  ]

  const p2pServerActions: Action[] = [
    ...serverActions,
    ...memberActions,
    ...webhookActions,
    ...outWebhookActions,
    ...voiceGuestActions,
  ]

  return {
    actions: p2pServerActions,
    withdrawRequest,
    transferRequest,
    confirmForget,
    roleMask,
    takeRole,
  }
})
export const p2pServerActions = peerServer.actions
