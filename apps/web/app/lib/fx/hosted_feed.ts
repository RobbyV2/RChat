// The hosted pipeline's side of the effects feed: a message or reaction as its list knows it.
import type { AccountSession } from '../client/session'
import { HostedDm, HostedServer } from '../place/place'
import { messageServer } from '../selectors'
import type { Message } from '../types'
import { threadKey } from '../view'
import { fxFeed } from './feed'

function listOf(account: AccountSession, m: Message) {
  const key =
    m.thread_root_id !== null
      ? threadKey(m.thread_root_id)
      : m.dm_id !== null
        ? `d${m.dm_id}`
        : m.channel_id !== null
          ? `c${m.channel_id}`
          : null
  if (key === null) return null
  if (m.dm_id !== null) return { key, place: HostedDm.open(account, m.dm_id) }
  const server = messageServer(account.store.getState(), m)
  return server === null ? null : { key, place: HostedServer.open(account, server) }
}

// `ack`: this account's own send, acknowledged; `first`: its list held no message before it.
export function hostedDelivered(
  account: AccountSession,
  message: Message,
  via: 'message' | 'ack',
  first = false
) {
  fxFeed.message(() => {
    const list = listOf(account, message)
    if (!list) return null
    return via === 'ack'
      ? { source: 'hosted', ...list, message, via, ...(first ? { first } : {}) }
      : { source: 'hosted', ...list, message, via }
  })
}

// `toggle`: this account's own choice here; `event`: anyone's, as the instance reports it.
export function hostedReacted(
  account: AccountSession,
  message: Message,
  change: {
    via: 'event' | 'toggle'
    actor: string
    emoji: string
    added: boolean
    previous: number | null
    count: number | null
  }
) {
  fxFeed.reaction(() => {
    const list = listOf(account, message)
    return list && { source: 'hosted', ...list, id: message.id, automation: false, ...change }
  })
}
