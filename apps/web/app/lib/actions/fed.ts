import {
  Ban,
  Copy,
  ExternalLink,
  Globe,
  KeyRound,
  ListMinus,
  ListPlus,
  Plus,
  RefreshCw,
  ShieldCheck,
  ShieldMinus,
  ShieldX,
} from 'lucide-react'
import { copyText } from '../clipboard'
import type { AccountSession } from '../client/session'
import { keyAction, type HostRow, type KeyAction } from '../fed/admin'
import type { FedAction } from '../fed/requests'
import { openMessageLink } from '../link_open'
import { isHost } from '../qualified'
import { supportsRemote } from '../remote/servers'
import type { SiteSettings } from '../types'
import { signedIn } from './global'
import type { Action, ActionCtx } from './types'

export const HOST_ACTIONS = [
  { id: 'retry', title: 'Retry instance now', icon: RefreshCw },
  { id: 'unblock', title: 'Unblock instance', icon: ShieldCheck },
  { id: 'allow', title: 'Add to allow list', icon: ListPlus },
  { id: 'unallow', title: 'Remove from allow list', icon: ListMinus },
  { id: 'trust', title: 'Trust new key', icon: KeyRound },
  { id: 'distrust', title: 'Distrust key', icon: ShieldX },
  { id: 'block_in', title: 'Block calls from instance', icon: ShieldMinus },
  { id: 'block', title: 'Block instance', icon: Ban },
  { id: 'copy_host', title: 'Copy host', icon: Copy },
  { id: 'open_site', title: 'Open its site', icon: ExternalLink },
] as const

type Choice = (typeof HOST_ACTIONS)[number]['id']

export function appliesTo(
  id: Choice,
  row: HostRow,
  settings: Pick<SiteSettings, 'fed' | 'fed_allowlist'>,
  kid?: string
) {
  if (kid !== undefined && id !== 'trust' && id !== 'distrust') return false
  const allowed = !settings.fed_allowlist || row.allowed
  switch (id) {
    case 'copy_host':
      return true
    case 'open_site':
      return isHost(row.host)
    case 'unblock':
      return row.state === 'blocked'
    case 'allow':
      return !!settings.fed_allowlist && !row.allowed
    case 'unallow':
      return !!settings.fed_allowlist && row.allowed
    case 'trust':
    case 'distrust':
      if (id === 'trust' && (!allowed || settings.fed === false || row.state === 'blocked'))
        return false
      return row.keys.some(key => (kid === undefined || key.kid === kid) && keyAction(key) === id)
    case 'retry':
      return allowed && row.state !== 'blocked' && row.state !== 'identity'
    case 'block':
    case 'block_in':
      return row.state !== 'blocked'
  }
}

export const fedDanger = (id: Choice) =>
  id === 'block' || id === 'block_in' || id === 'unallow' || id === 'trust' || id === 'distrust'

interface Panel {
  rows: HostRow[]
  busy: boolean
  apply(host: string, action: FedAction): void
  chooseKey(host: string, action: KeyAction, kid?: string): void
}

// Read the row again when a menu or a confirmation runs. A target alone never
// grants an action, and closing the page or changing accounts retires its rows.
const panels = new WeakMap<AbortSignal, Panel>()
export function bindFedPanel(account: AccountSession, panel: Panel) {
  const mark = account.lifetime.sessionMark()
  panels.set(mark, panel)
  return () => {
    if (panels.get(mark) === panel) panels.delete(mark)
  }
}

const admin = ({ s }: ActionCtx) => signedIn(s) && s.me?.is_site_admin === true

function subject(ctx: ActionCtx, id: Choice) {
  if (!admin(ctx) || ctx.s.adminPage?.section !== 'fed') return null
  const host =
    ctx.target.kind === 'fed_host'
      ? ctx.target.host
      : ctx.target.kind === 'none'
        ? ctx.s.adminPage.item
        : null
  const panel = panels.get(ctx.acct.lifetime.sessionMark())
  const row = panel?.rows.find(row => row.host === host)
  const kid = ctx.target.kind === 'fed_host' ? ctx.target.kid : undefined
  return panel && row && appliesTo(id, row, ctx.s.settings, kid)
    ? { panel, host: row.host, kid }
    : null
}

export const fedActions: Action[] = [
  {
    id: 'remote_servers',
    title: 'Servers on other instances',
    scope: 'global',
    icon: Globe,
    keywords: ['join', 'federation', 'remote', 'leave'],
    available: ({ s }) => supportsRemote(s),
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'remote_servers' }),
  },
  {
    id: 'admin.fed',
    title: 'Open other instances',
    scope: 'admin',
    icon: Globe,
    keywords: ['federation', 'health', 'compatibility', 'connections'],
    available: admin,
    run: ({ acct }) => acct.store.getState().openAdmin('fed'),
  },
  {
    id: 'fed.add',
    title: 'Add an instance',
    scope: 'admin',
    icon: Plus,
    keywords: ['federation', 'host'],
    available: admin,
    run: ({ acct }) => acct.store.getState().openAdmin('fed', null, 'add_instance'),
  },
  ...HOST_ACTIONS.map(({ id, title, icon }): Action => ({
    id: 'fed.' + id,
    title,
    icon,
    scope: 'admin',
    targets: ['fed_host'],
    danger: fedDanger(id),
    available: ctx => !!subject(ctx, id),
    disabled: ctx => subject(ctx, id)?.panel.busy ?? true,
    run: ctx => {
      const target = subject(ctx, id)
      if (!target || target.panel.busy) return
      const { host, panel } = target
      if (id === 'copy_host') return void copyText(host, 'Host copied', ctx.acct)
      if (id === 'open_site') return openMessageLink(ctx.acct, 'https://' + host, null, false)
      if (id === 'trust' || id === 'distrust') return panel.chooseKey(host, id, target.kid)
      if (id !== 'block' && id !== 'block_in' && id !== 'unallow') return panel.apply(host, id)
      ctx.s.askConfirm({
        title,
        body:
          id === 'unallow'
            ? `Remove ${host} from the allow list? Calls in both directions will stop while the allow list is required.`
            : id === 'block'
              ? `Stop all calls to and from ${host} for every service?`
              : `Stop incoming calls from ${host}? People here can still send to it.`,
        bodyName: host,
        confirm:
          id === 'unallow'
            ? 'Remove from allow list'
            : id === 'block'
              ? 'Block instance'
              : 'Block incoming calls',
        action: () => {
          const { acct } = ctx
          if (ctx.mark !== acct.lifetime.sessionMark()) return
          const fresh = subject(
            { ...ctx, s: acct.store.getState(), target: { kind: 'fed_host', host } },
            id
          )
          if (fresh && !fresh.panel.busy) fresh.panel.apply(host, id)
        },
      })
    },
  })),
]
