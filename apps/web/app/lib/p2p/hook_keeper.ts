import { ask, sendTo, signedInTo } from '../asks'
import type { AccountSession } from '../client/session'
import { time } from '../platform/time'
import { readEmbeds } from '../rich_embeds'
import type { P2pApp } from './app/runtime'
import type { RoomHook } from './hooks'
import { SlowModeError } from './server/types'
import { ops } from '../api/gen'

// Signs the posts that wait on the account's instance for the webhooks this identity keeps.
// A post is acknowledged once a message carrying it is in the room, so a device that goes away
// in between leaves it for the next one.

const CHECK_MS = 300_000
const SETTLE_MS = 3_000

// One of the account's webhooks as its instance lists it.
export interface KeptHook {
  id: number
  ik: string
  room: string
  hook: string
  pending: number
}

// What the room says about a webhook the instance lists for this identity: `keep` while this
// identity signs its posts, `drop` once the room removed it or gave it to someone else, `wait`
// while the room is not read here.
export const keeping = (
  kept: KeptHook,
  me: string,
  room: { awaitingAcl?: boolean; me: string | null; hooks: readonly RoomHook[] } | null | undefined
): 'keep' | 'drop' | 'wait' => {
  if (kept.ik !== me || !room || room.awaitingAcl) return 'wait'
  if (room.me !== 'join') return 'drop'
  const hook = room.hooks.find(h => h.id === kept.hook)
  return hook && hook.keeper === me ? 'keep' : 'drop'
}

// How many rooms are read here: a pass follows when one more is.
const read = (servers: Record<string, { awaitingAcl?: boolean }>) =>
  Object.values(servers).filter(v => !v.awaitingAcl).length

export const startP2pHooks = (account: AccountSession, app: P2pApp) => {
  const username = account.store.getState().me?.username
  if (!username) return () => {}
  let stopped = false
  let running: Promise<void> | null = null
  let again = false
  const on = () => {
    const s = account.store.getState()
    return (
      !stopped &&
      app.isCurrent() &&
      signedInTo(account) &&
      s.me?.username === username &&
      !s.guest &&
      s.settings.p2p &&
      s.settings.incoming_webhooks !== false
    )
  }
  const drain = async (kept: KeptHook) => {
    const posts = await sendTo(account, ask.call(ops.list_posts, { path: { id: kept.id } }))
    const done: number[] = []
    try {
      for (const post of posts) {
        if (!on()) return
        if (post.body === null) {
          done.push(post.id)
          continue
        }
        try {
          const outcome = await app.p2pServer.signHookPost(kept.room, kept.hook, {
            hp: String(post.id),
            body: post.body.content,
            emb: readEmbeds(post.body.embeds ?? []),
          })
          if (outcome === null || outcome === 'not_keeper') return
          done.push(post.id)
        } catch (e) {
          // Slow mode holds the rest for a later pass; a post the room refuses is dropped.
          if (e instanceof SlowModeError) return
          done.push(post.id)
        }
      }
    } finally {
      if (done.length)
        await sendTo(
          account,
          ask.call(ops.ack_posts, { path: { id: kept.id }, body: { ids: done } })
        ).catch(() => {})
    }
  }
  const pass = async () => {
    const st = app.useP2p.getState()
    if (!on() || !st.me || st.elsewhere) return
    const me = st.me
    const hooks = await sendTo(account, ask.call(ops.list_hooks, {}))
    for (const kept of hooks) {
      if (!on()) return
      const state = keeping(kept, me, app.useP2p.getState().servers[kept.room])
      if (state === 'drop')
        await sendTo(account, ask.call(ops.delete_hook, { path: { id: kept.id } })).catch(() => {})
      else if (state === 'keep' && kept.pending > 0) await drain(kept).catch(() => {})
    }
  }
  const check = () => {
    if (running) {
      again = true
      return
    }
    running = (async () => {
      do {
        again = false
        await pass().catch(() => {})
      } while (again && !stopped)
      running = null
    })()
  }
  let settle: (() => void) | null = null
  const later = () => {
    settle ??= time().after(SETTLE_MS, () => {
      settle = null
      check()
    })
  }
  later()
  const offView = app.useP2p.subscribe((now, before) => {
    if (now.elsewhere !== before.elsewhere || read(now.servers) !== read(before.servers)) later()
  })
  const offStore = account.store.subscribe((now, before) => {
    if (now.p2pHooksRev !== before.p2pHooksRev) check()
    else if (now.settings !== before.settings) later()
  })
  const every = time().every(CHECK_MS, check)
  return () => {
    stopped = true
    settle?.()
    every()
    offView()
    offStore()
  }
}
