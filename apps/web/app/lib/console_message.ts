import { ops } from './api/gen'
import { apiTail } from './api_version'
import { destinationChannel, loadedMessage } from './channel_content'
import type { BuiltRequest, FormValue, Operation } from './openapi'
import { hostedDmSeal, hostedServerSeal } from './sealing'
import type { RChatState } from './store_types'

type Target = 'channel' | 'dm' | 'thread'

const targets = new Map<string, Target>([
  [ops.send_channel_message.path, 'channel'],
  [ops.send_dm_message.path, 'dm'],
  [ops.send_thread_message.path, 'thread'],
])

export const consoleMessageTarget = (op: Pick<Operation, 'method' | 'path'>) =>
  op.method === 'POST' ? (targets.get(apiTail(op.path) ?? '') ?? null) : null

// A confirmed request has the entered ID in its path, including when it came from history.
export function consolePostChannel(s: RChatState, r: Pick<BuiltRequest, 'method' | 'path'>) {
  if (r.method !== 'POST') return null
  const segment = /\/(\d+)(?=\/|$)/.exec(r.path)
  if (!segment) return null
  const target = consoleMessageTarget({
    method: r.method,
    path: r.path.replace(segment[0], '/{id}'),
  })
  return target ? (consoleMessagePlace(s, target, segment[1])?.channel ?? null) : null
}

// Resolve only the destination entered in this request, from the account's loaded conversations.
export function consoleMessagePlace(s: RChatState, target: Target, value: FormValue | undefined) {
  if (typeof value !== 'string' || !/^\d+$/.test(value.trim())) return null
  const id = Number(value)
  if (!Number.isSafeInteger(id) || id <= 0) return null
  const root = target === 'thread' ? loadedMessage(s, id) : undefined
  const channel = target === 'channel' ? id : root?.channel_id
  if (channel != null) {
    const at = destinationChannel(s, `c${channel}`)
    if (!at) return null
    return { channel, stored: hostedServerSeal(s.servers[at.server].seal, false, s.settings).on }
  }
  const dm = target === 'dm' ? id : root?.dm_id
  if (dm == null) return null
  const known = s.dms.find(d => d.id === dm)
  return known ? { channel: null, stored: hostedDmSeal(known.seal, s.settings).on } : null
}
