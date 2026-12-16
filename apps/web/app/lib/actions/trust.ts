import { CircleStop, Copy, RefreshCw, Settings, ShieldCheck } from 'lucide-react'
import { copyText } from '../clipboard'
import { cancelRunning, checks } from '../trust/checks'
import { tokenLine } from '../trust/view'
import type { Action, ActionCtx } from './types'

// Proof of work: renew the account's token, read its state, and stop the device's check. From
// the palette, the status chip's menu and the account's row in the settings.

const wanted = ({ acct }: ActionCtx) => acct.conn.trust.view().wanted

const where = ({ target }: ActionCtx) => (target.kind === 'trust' ? target.where : null)

export const renewToken = async ({ acct }: ActionCtx) => {
  const token = await acct.conn.trust.fresh('foreground', acct.conn.trust.usable()?.token ?? null)
  if (token) acct.conn.ws.renewTrust(token)
}

export const trustActions: Action[] = [
  {
    id: 'trust.renew',
    title: 'Renew proof of work token',
    keywords: ['proof of work', 'token', 'puzzle', 'check'],
    icon: RefreshCw,
    scope: 'global',
    group: 'settings',
    targets: ['trust'],
    order: 10,
    available: ctx => wanted(ctx) && where(ctx) !== 'chip',
    run: ctx => renewToken(ctx),
  },
  {
    id: 'trust.status',
    title: 'Proof of work status',
    keywords: ['proof of work', 'token', 'puzzle'],
    icon: ShieldCheck,
    scope: 'global',
    group: 'settings',
    subtitle: ({ acct }) => tokenLine(acct.conn.trust.view()),
    available: wanted,
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: 'profile' }),
  },
  {
    id: 'trust.copy_status',
    title: 'Copy status',
    icon: Copy,
    scope: 'global',
    targets: ['trust'],
    order: 20,
    menu: true,
    available: ctx => where(ctx) === 'account',
    run: ({ acct }) => void copyText(tokenLine(acct.conn.trust.view()), 'Copied', acct),
  },
  {
    id: 'trust.cancel',
    title: 'Cancel the device check',
    keywords: ['proof of work', 'stop', 'check'],
    icon: CircleStop,
    scope: 'global',
    targets: ['trust'],
    order: 10,
    available: ctx => checks.get().running !== null && where(ctx) !== 'account',
    run: () => cancelRunning(),
  },
  {
    id: 'trust.settings',
    title: 'Settings',
    icon: Settings,
    scope: 'global',
    targets: ['trust'],
    order: 30,
    menu: true,
    available: ctx => where(ctx) === 'chip',
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: 'general' }),
  },
]
