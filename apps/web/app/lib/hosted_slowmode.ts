import { destinationChannel, loadedMessage } from './channel_content'
import { memberPostsRefusal } from './channel_follows'
import type { AccountSession } from './client/session'
import { offAccount, rate, Refused } from './refusal'
import { dmWriteBlock, policyOf } from './policy'
import { SLOWMODE_MAX } from './rules'
import { int, obj, record } from './schema'
import { channelCan } from './selectors'
import { defineSetting, versioned } from './settings'
import { slowModeRefusal, slowRefusalWait } from './slowmode'
import type { RChatState } from './store_types'
import type { Message } from './types'

export interface SlowPost {
  sent: number
  retry: number
  interval: number
  pending?: number
}
export type SlowPosts = Record<number, SlowPost>

const MAX_PLACES = 512
const retention = SLOWMODE_MAX * 1000
const millis = int({ min: 0 })
const stored = obj({
  posts: record(
    obj({ sent: millis, retry: millis, interval: int({ min: 0, max: SLOWMODE_MAX }) }),
    {
      max: MAX_PLACES,
    }
  ),
}).map(value => value.posts)
const history = defineSetting<SlowPosts>({
  scope: 'account',
  key: username => 'rchat_slow_posts:' + (username ?? '@guest'),
  ...versioned(1, stored, posts => ({ posts }), {}),
})

function recent(posts: SlowPosts, now: number, persist: boolean): SlowPosts {
  const entries: [number, SlowPost][] = []
  for (const [key, p] of Object.entries(posts)) {
    const id = Number(key)
    if (!Number.isSafeInteger(id) || id <= 0 || String(id) !== key) continue
    const sent = p.sent <= now && p.sent > now - retention ? p.sent : 0
    const retry = p.retry > now && p.retry <= now + retention ? p.retry : 0
    const pending = persist ? undefined : p.pending
    if (sent || retry || pending !== undefined)
      entries.push([id, { sent, retry, interval: p.interval, pending }])
  }
  if (entries.length > MAX_PLACES) {
    const activity = (p: SlowPost) => Math.max(p.sent, p.retry, p.pending ?? 0)
    entries.sort(([, a], [, b]) => activity(b) - activity(a))
    entries.length = MAX_PLACES
  }
  return Object.fromEntries(entries)
}

export const restoreSlowPosts = (acct: AccountSession, username: string | null) =>
  recent(history.read(acct.conn, username), acct.time.now(), true)

function threadParent(state: RChatState, key: string) {
  const root = Number(key.slice(1))
  return state.panel?.kind === 'thread' && state.panel.root.id === root
    ? state.panel.root
    : loadedMessage(state, root)
}

export function slowChannelId(state: RChatState, key: string | null) {
  if (key?.startsWith('c')) return Number(key.slice(1))
  if (!key?.startsWith('t')) return null
  return threadParent(state, key)?.channel_id ?? null
}

export function hostedSlowMode(state: RChatState, key: string | null) {
  const id = slowChannelId(state, key)
  const at = id === null ? null : destinationChannel(state, 'c' + id)
  const slowSeconds = at?.channel.slowmode_seconds ?? 0
  const slowExempt =
    !!at && slowSeconds > 0 && !state.guest && channelCan(state, at.server, id).bypassSlowmode
  const p = id === null ? undefined : state.slowPosts[id]
  const sent = Math.max(p?.sent ?? 0, p?.pending ?? 0)
  const slowUntil =
    !p || slowExempt
      ? 0
      : Math.max(
          sent && slowSeconds ? sent + slowSeconds * 1000 : 0,
          !at || p.interval === slowSeconds ? p.retry : 0
        )
  return { slowSeconds, slowExempt, slowUntil }
}

// A long-running upload can still hold the post after its first interval has elapsed.
export function hostedPostRefusal(state: RChatState, key: string | null, now: number) {
  if (key && policyOf(state)?.values.dm_writes === false) {
    const dmId = key.startsWith('d')
      ? Number(key.slice(1))
      : key.startsWith('t')
        ? threadParent(state, key)?.dm_id
        : null
    const dm = dmId && state.dms.find(d => d.id === dmId)
    if (dm && !dm.is_self) {
      const line = dmWriteBlock(state, dm.other.username)
      if (line) return new Refused(offAccount('dm_writes', line))
    }
  }
  const id = slowChannelId(state, key)
  if (id !== null && destinationChannel(state, 'c' + id)?.channel.member_posts === false)
    return memberPostsRefusal()
  const slow = hostedSlowMode(state, key)
  const wait = slowModeRefusal(slow.slowUntil, now)
  if (wait || !slow.slowSeconds || slow.slowExempt) return wait
  return id !== null && state.slowPosts[id]?.pending !== undefined
    ? new Refused(rate('slowmode', 1, 'Sending your previous message'))
    : null
}

const empty: SlowPost = { sent: 0, retry: 0, interval: 0 }

function update(
  acct: AccountSession,
  id: number,
  change: (p: SlowPost) => SlowPost,
  persist: boolean
) {
  const s = acct.store.getState()
  const before = s.slowPosts[id] ?? empty
  const after = change(before)
  if (
    before.sent === after.sent &&
    before.retry === after.retry &&
    before.interval === after.interval &&
    before.pending === after.pending
  )
    return
  const now = acct.time.now()
  const slowPosts = recent({ ...s.slowPosts, [id]: after }, now, false)
  acct.store.setState({ slowPosts })
  if (persist && (s.me || s.guest)) {
    const owner = s.me?.username ?? null
    const saved = history.read(acct.conn, owner)
    history.write(acct.conn, recent({ ...saved, [id]: after }, now, true), owner)
  }
}

export function readSlowMessages(acct: AccountSession, rows: readonly Message[], offset: number) {
  const me = acct.store.getState().me?.username
  if (!me) return
  const newest = new Map<number, number>()
  for (const m of rows) {
    if (
      m.channel_id === null ||
      m.author.username !== me ||
      (m.kind !== 'user' && m.kind !== 'poll')
    )
      continue
    newest.set(m.channel_id, Math.max(newest.get(m.channel_id) ?? 0, m.created_at * 1000 - offset))
  }
  const now = acct.time.now()
  for (const [id, time] of newest) {
    const at = Math.round(Math.min(time, now))
    if (at > now - retention) update(acct, id, p => (at > p.sent ? { ...p, sent: at } : p), false)
  }
}

// The composer reserves a post for the channel and its threads. The raw console records only
// what the server answered, even when the composer already knows it must wait.
export const beginChannelPost = (
  acct: AccountSession,
  key: string | null,
  source: 'composer' | 'console' = 'composer'
) => {
  const s = acct.store.getState()
  const id = slowChannelId(s, key)
  const { slowSeconds, slowExempt } = hostedSlowMode(s, key)
  const now = acct.time.now()
  const remember = id !== null && slowSeconds > 0 && !slowExempt
  const reserved = source === 'composer' && remember
  if (source === 'composer') {
    const waiting = hostedPostRefusal(s, key, now)
    if (waiting) throw waiting
  }
  if (reserved) update(acct, id, p => ({ ...p, pending: now }), false)
  const pendingAfter = (p: SlowPost) => (reserved && p.pending === now ? undefined : p.pending)
  const mark = acct.lifetime.sessionMark()
  const current = () => {
    const state = acct.store.getState()
    return (
      mark === acct.lifetime.sessionMark() &&
      s.guest === state.guest &&
      s.me?.username === state.me?.username
    )
  }
  return {
    sent() {
      if (id === null || !current()) return
      update(
        acct,
        id,
        p => ({ ...p, sent: acct.time.now(), retry: 0, pending: pendingAfter(p) }),
        remember
      )
    },
    failed(e: unknown) {
      if (id === null || !current()) return
      const wait = slowRefusalWait(e)
      if (wait !== null)
        update(
          acct,
          id,
          p => ({
            ...p,
            pending: pendingAfter(p),
            retry: acct.time.now() + wait * 1000,
            interval: slowSeconds,
          }),
          true
        )
      else if (reserved) update(acct, id, p => ({ ...p, pending: pendingAfter(p) }), false)
    },
  }
}

export async function sendChannelPost<T>(
  acct: AccountSession,
  key: string | null,
  send: () => Promise<T>
): Promise<T> {
  const post = beginChannelPost(acct, key)
  try {
    const result = await send()
    post.sent()
    return result
  } catch (error) {
    post.failed(error)
    throw error
  }
}
