import { ShieldCheck, ShieldX } from 'lucide-react'
import { errorText } from '../slices/ctx'
import type { RChatState } from '../store_types'
import type { Action, ActionCtx } from './types'

const approvedHere = (s: RChatState) => s.e2ee.device?.state === 'active'

const deviceOf = (ctx: ActionCtx) =>
  ctx.target.kind === 'e2ee_device' && ctx.target.id !== ctx.s.e2ee.device?.id ? ctx.target : null

const pendingOthers = (s: RChatState) =>
  s.e2ee.own.some(d => d.state === 'pending' && d.id !== s.e2ee.device?.id)

export const e2eeActions: Action[] = [
  {
    id: 'e2ee_approve_device',
    title: 'Approve a device',
    keywords: ['encryption', 'scan', 'qr', 'code'],
    icon: ShieldCheck,
    scope: 'global',
    targets: ['e2ee_device'],
    order: 100,
    available: ctx => {
      if (!approvedHere(ctx.s)) return false
      const d = deviceOf(ctx)
      return ctx.target.kind === 'e2ee_device' ? !!d?.pending : pendingOthers(ctx.s)
    },
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'e2ee_scan' }),
  },
  {
    id: 'e2ee_revoke_device',
    title: 'Revoke device',
    icon: ShieldX,
    scope: 'global',
    targets: ['e2ee_device'],
    danger: true,
    order: 110,
    available: ctx => approvedHere(ctx.s) && deviceOf(ctx) !== null,
    run: ctx => {
      const d = deviceOf(ctx)
      if (!d) return
      const st = ctx.acct.store.getState()
      st.askConfirm({
        title: 'Revoke device',
        body: `Revoke ${d.label ?? 'this device'}? It can't read new messages after this.`,
        confirm: 'Revoke',
        action: () =>
          void ctx.acct.store
            .getState()
            .e2eeRevoke(d.id)
            .catch(e => ctx.acct.store.getState().setError(errorText(e))),
      })
    },
  },
]
