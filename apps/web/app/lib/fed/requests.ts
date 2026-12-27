import { ask, asked, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { PagesSource } from '../load'
import { isHomeHost } from '../qualified'
import { serverHost } from '../remote/servers'
import type { ReAuthBody } from '../types'
import { hostRow, type HostRow, type KeyAction } from './admin'
import { connections } from './connections'

export type FedAction = 'block' | 'block_in' | 'unblock' | 'retry' | 'add' | 'allow' | 'unallow'
export type KeyChange = { action: KeyAction; kid: string; reauth: ReAuthBody }

const RESULTS: Record<FedAction | KeyAction, string> = {
  add: 'Added instance',
  allow: 'Added to the allow list',
  unallow: 'Removed from the allow list',
  trust: 'Trusted the selected key for',
  distrust: 'Retired the selected key for',
  retry: 'Retry requested for',
  block: 'Blocked instance',
  block_in: 'Blocked calls from',
  unblock: 'Unblocked instance',
}

export const hostPage = (
  cursor: string | null,
  signal: AbortSignal,
  notice?: (line: string | null) => void
) =>
  asked(ask.call(ops.fed_hosts, { query: { cursor }, signal }), page => {
    if (!signal.aborted && cursor === null) notice?.(page.key_notice ?? null)
    return { items: page.items.map(hostRow), next: page.next }
  })

export function newHost(text: string, home: string) {
  const host = serverHost(text)
  if (!host || isHomeHost(host, home))
    throw new Error(
      'Enter the host of another instance, such as chat.example.org or chat.example.org:8443.'
    )
  return host
}

export async function changeHost(
  account: AccountSession,
  source: Pick<PagesSource<HostRow>, 'change'>,
  host: string,
  change: FedAction | KeyChange
) {
  const signal = account.lifetime.sessionMark()
  const body = typeof change === 'string' ? { action: change } : change
  const next = await sendTo(account, ask.call(ops.fed_action, { path: { host }, body, signal }))
  if (signal.aborted) return
  if (next.host !== host) throw new Error('The instance answered for a different host.')
  const row = hostRow(next)
  source.change(items => {
    if (body.action === 'add' && !items.some(item => item.host === host)) return [...items, row]
    return items.map(item => (item.host === host ? row : item))
  })
  connections(account).outbox({ host })
  account.store.getState().showToast(RESULTS[body.action], host)
  return row
}
