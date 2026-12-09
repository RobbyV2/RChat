// The menus of a P2P server: its rail tile and header, a P2P rail folder, its channels, its
// members and its roles.


import {
  Bot,
  Copy,
  Crown,
  Globe,
  GlobeLock,
  Link2,
  Mic,
  MicOff,
  PhoneOff,
  ShieldCheck,
  Webhook,
} from 'lucide-react'

import { TRANSFER_CO_OWNERS_TEXT, transferText, WITHDRAW_TEXT } from '../p2p/flows'
import { ownsP2pServer, type MemberView, type ServerView } from '../p2p/server/types'
import { P } from '../p2p/state'
import { guestIdOf } from '../p2p/voice_guests'
import { copyText } from '../clipboard'
import { NOT_PUBLISHED_TEXT, PUBLISH_WARNING } from '../p2p/bridge_label'
import { maskOf } from '../store'
import type { ConfirmRequest } from '../store_types'
import type { Action, ActionCtx } from './types'
import { labelsOf } from './ctx'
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
  ]

  // A room's incoming webhooks: who manages them opens the list from the server or a text
  // channel, and each row of the list has its menu.
  const hooksAt = (ctx: ActionCtx) => {
    const t = ctx.target
    const v = t.kind === 'p2p_server' || t.kind === 'p2p_channel' ? t.v : null
    if (!v || !v.hooksManaged || v.readOnly) return null
    return t.kind === 'p2p_channel' && t.ch.kind === 'voice' ? null : v
  }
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
    ...voiceGuestActions,
  ]

  return {
    actions: p2pServerActions,
    withdrawRequest,
    transferRequest,
    confirmForget,
    roleMask,
  }
})
export const p2pServerActions = peerServer.actions
