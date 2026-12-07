// The menus of a P2P server: its rail tile and header, a P2P rail folder, its channels, its
// members and its roles.

import { P2pRoom } from '../place/place'
import { featureAt, isUnsupported } from '../place/feature'
import { webhooks as webhooksFeature, type HookRow } from '../place/webhooks'
import { outgoingWebhooks as outgoingFeature, type OutRow } from '../place/outgoing_webhooks'

import {
  Bot,
  Copy,
  Crown,
  Globe,
  GlobeLock,
  KeyRound,
  Link2,
  Mic,
  MicOff,
  PhoneOff,
  Send,
  ShieldCheck,
  Trash2,
  UserCheck,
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
  }
})
export const p2pServerActions = peerServer.actions
