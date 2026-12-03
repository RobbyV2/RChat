import { KeyRound, Pencil, RefreshCw, ShieldCheck, ShieldX, Smartphone } from 'lucide-react'
import type { RChatState } from '../store_types'
import type { Action, ActionCtx } from './types'

const approvedHere = (s: RChatState) => s.e2ee.device?.state === 'active'

const deviceOf = (ctx: ActionCtx) =>
  ctx.target.kind === 'e2ee_device' && !ctx.target.revoked ? ctx.target : null

const otherOf = (ctx: ActionCtx) => {
  const d = deviceOf(ctx)
  return d && d.id !== ctx.s.e2ee.device?.id ? d : null
}

const pendingOthers = (s: RChatState) =>
  s.e2ee.own.some(d => d.state === 'pending' && d.id !== s.e2ee.device?.id)

export const e2eeActions: Action[] = [
  {
    id: 'e2ee_devices',
    title: 'Encryption devices',
    keywords: ['encryption', 'devices', 'keys', 'approve', 'revoke'],
    icon: Smartphone,
    scope: 'global',
    available: ({ s }) => s.me !== null && !s.guest && s.settings.e2ee === true,
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: 'sessions' }),
  },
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
      return ctx.target.kind === 'e2ee_device' ? !!otherOf(ctx)?.pending : pendingOthers(ctx.s)
    },
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'scan' }),
  },
  {
    id: 'e2ee_rename_device',
    title: 'Rename device',
    icon: Pencil,
    scope: 'global',
    targets: ['e2ee_device'],
    order: 105,
    available: ctx => deviceOf(ctx) !== null,
    run: ctx => {
      const d = deviceOf(ctx)
      if (d) ctx.acct.store.getState().e2eeDialog({ kind: 'rename', id: d.id, label: d.label })
    },
  },
  {
    id: 'e2ee_revoke_device',
    title: 'Revoke device',
    icon: ShieldX,
    scope: 'global',
    targets: ['e2ee_device'],
    danger: true,
    order: 110,
    available: ctx => approvedHere(ctx.s) && otherOf(ctx) !== null,
    run: ctx => {
      const d = otherOf(ctx)
      if (d) ctx.acct.store.getState().e2eeDialog({ kind: 'revoke', id: d.id, label: d.label })
    },
  },
  {
    id: 'e2ee_new_key',
    title: 'Make a new encryption key',
    keywords: ['encryption', 'key', 'rotate', 'identity'],
    icon: KeyRound,
    scope: 'global',
    available: ({ s }) => s.e2ee.device !== null,
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'new_key' }),
  },
  {
    id: 'e2ee_approved_only',
    title: 'Only approved devices can read',
    keywords: ['encryption', 'devices', 'approve'],
    icon: ShieldCheck,
    scope: 'global',
    available: ({ s }) => approvedHere(s) && s.e2ee.holdsKey,
    checked: ({ s }) => s.e2ee.approvedOnly,
    run: ({ acct, s }) =>
      void acct.store
        .getState()
        .e2eeApprovedOnly(!s.e2ee.approvedOnly)
        .catch(e => acct.store.getState().setError(e instanceof Error ? e.message : String(e))),
  },
  {
    id: 'e2ee_rotate_now',
    title: 'Rotate keys now',
    keywords: ['encryption', 'keys', 'renew'],
    icon: RefreshCw,
    scope: 'dm',
    targets: ['dm'],
    available: ({ s, dm }) => {
      const gid = dm ? s.e2ee.dms[dm.id] : undefined
      return !!gid && s.e2ee.groups[gid]?.state === 'live'
    },
    run: ({ acct, dm }) => {
      if (dm)
        void acct.store
          .getState()
          .e2eeRotateNow(dm.id)
          .catch(() => {})
    },
  },
]
