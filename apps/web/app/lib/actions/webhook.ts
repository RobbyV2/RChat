// The menus of a webhook's row and of an outgoing webhook's row, in a server's or a P2P server's
// settings: what needs no form.

import { Copy, KeyRound, Send, Trash2, UserCheck } from 'lucide-react'
import { copyText } from '../clipboard'
import { featureAt, isUnsupported } from '../place/feature'
import { outgoingWebhooks } from '../place/outgoing_webhooks'
import type { HostedServer, P2pRoom } from '../place/place'
import { webhooks } from '../place/webhooks'
import { myPerms } from '../store'
import { Perm, hasPerm } from '../types'
import { signedIn } from './global'
import type { Action, ActionCtx } from './types'

// Whether the reader manages the place's webhooks now.
const manages = ({ s }: ActionCtx, place: HostedServer | P2pRoom) => {
  if (place.kind === 'hostedServer') {
    const perms = myPerms(s, place.server)
    return (
      signedIn(s) && (hasPerm(perms, Perm.ManageWebhooks) || hasPerm(perms, Perm.ManageChannels))
    )
  }
  if (!place.app.isCurrent()) return false
  const v = place.app.useP2p.getState().servers[place.room]
  return !!v && v.hooksManaged && !v.readOnly
}

const hookOf = (ctx: ActionCtx) => {
  const t = ctx.target
  if (t.kind !== 'webhook' || !manages(ctx, t.place)) return null
  const hooks = featureAt(webhooks, t.place)
  return isUnsupported(hooks) ? null : { hooks, row: t.row }
}

const outHookOf = (ctx: ActionCtx) => {
  const t = ctx.target
  if (t.kind !== 'out_webhook' || !manages(ctx, t.place)) return null
  const hooks = featureAt(outgoingWebhooks, t.place)
  return isUnsupported(hooks) ? null : { hooks, row: t.row }
}

const failed = (ctx: ActionCtx) =>
  ctx.acct.lifetime.inSession((e: unknown) =>
    ctx.acct.store.getState().setError(e instanceof Error ? e.message : String(e))
  )

// Asks, then runs `work` while the session that asked is still the one signed in.
const confirmed = (
  ctx: ActionCtx,
  ask: { title: string; body: string; confirm: string },
  work: () => Promise<unknown>
) =>
  ctx.acct.store.getState().askConfirm({
    ...ask,
    action: ctx.acct.lifetime.inSession(() => void work().catch(failed(ctx))),
  })

const onHook = { scope: 'server', targets: ['webhook'] } as const
const onOutHook = { scope: 'server', targets: ['out_webhook'] } as const

export const webhookActions: Action[] = [
  {
    id: 'webhook_copy_url',
    secret: true,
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
    id: 'webhook_rotate',
    secret: true,
    title: 'New URL',
    icon: KeyRound,
    ...onHook,
    order: 110,
    available: ctx => hookOf(ctx)?.row.mine === true,
    run: ctx => {
      const t = hookOf(ctx)
      if (t)
        confirmed(
          ctx,
          {
            title: 'New webhook URL',
            body: `Make a new URL for ${t.row.name}? The current URL stops working right away.`,
            confirm: 'Make new URL',
          },
          () => t.hooks.newUrl(t.row)
        )
    },
  },
  {
    id: 'webhook_test',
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
      if (t) void t.hooks.test?.(t.row).catch(failed(ctx))
    },
  },
  {
    // A webhook someone else's devices sign for, where the place has such keepers.
    id: 'webhook_take_over',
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
      const { takeOver } = t?.hooks ?? {}
      if (t && takeOver)
        confirmed(
          ctx,
          {
            title: 'Take over webhook',
            body: `Take over ${t.row.name}? Your devices sign its posts from now on. It gets a new URL on your instance, and its current URL stops working.`,
            confirm: 'Take over',
          },
          () => takeOver(t.row)
        )
    },
  },
  {
    id: 'webhook_delete',
    title: 'Delete Webhook',
    icon: Trash2,
    danger: true,
    ...onHook,
    order: 200,
    available: ctx => hookOf(ctx) !== null,
    run: ctx => {
      const t = hookOf(ctx)
      if (t)
        confirmed(
          ctx,
          {
            title: 'Delete webhook',
            body: `Delete ${t.row.name}? Its URL stops working. Messages it posted stay.`,
            confirm: 'Delete',
          },
          () => t.hooks.remove(t.row)
        )
    },
  },
  {
    id: 'out_webhook_test',
    title: 'Send Test Event',
    icon: Send,
    ...onOutHook,
    order: 100,
    available: ctx => outHookOf(ctx)?.row.mine === true,
    run: ctx => {
      const t = outHookOf(ctx)
      if (!t) return
      const queued = ctx.acct.lifetime.inSession(() =>
        ctx.acct.store.getState().showToast('Test event queued')
      )
      void t.hooks.test(t.row).then(queued, failed(ctx))
    },
  },
  {
    id: 'out_webhook_new_secret',
    secret: true,
    title: 'New Secret',
    icon: KeyRound,
    ...onOutHook,
    order: 110,
    available: ctx => outHookOf(ctx)?.row.mine === true,
    run: ctx => {
      const t = outHookOf(ctx)
      if (t)
        confirmed(
          ctx,
          {
            title: 'New signing secret',
            body: `Make a new secret for ${t.row.name}? Requests are signed with it from now on.`,
            confirm: 'Make new secret',
          },
          () =>
            t.hooks
              .newSecret(t.row)
              .then(made => copyText(made.value, 'Copied the new secret', ctx.acct))
        )
    },
  },
  {
    id: 'out_webhook_delete',
    title: 'Delete Outgoing Webhook',
    icon: Trash2,
    danger: true,
    ...onOutHook,
    order: 200,
    available: ctx => outHookOf(ctx) !== null,
    run: ctx => {
      const t = outHookOf(ctx)
      if (t)
        confirmed(
          ctx,
          {
            title: 'Delete outgoing webhook',
            body: `Delete ${t.row.name}? Pending deliveries are dropped.`,
            confirm: 'Delete',
          },
          () => t.hooks.remove(t.row)
        )
    },
  },
]
