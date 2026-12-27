import { operation, sendTo } from '../asks'
import { ops } from '../api/gen'
import { fromBase64, randomHex, toBase64 } from '../bytes'
import type { AccountSession } from '../client/session'
import { arr, int, obj, str, type Infer } from '../schema'
import { bindWakuNode } from '../waku'

const choice = obj({
  name: str({ min: 1, max: 32 }).refine(s => /^[a-zA-Z0-9_-]+$/.test(s), 'a node label'),
  cluster: int({ min: 0, max: 65535 }).refine(c => c !== 1, 'a private cluster'),
  shard: int({ min: 0, max: 1023 }),
  selection: str({ min: 32, max: 32 }).refine(s => /^[a-f0-9]+$/.test(s), 'a selection'),
})
export type Choice = Infer<typeof choice>
const frame = obj({ topic: str({ max: 40 }), payload: str({ max: 292 }) })
const list = { ...ops.waku_nodes, ok: obj({ nodes: arr(choice, { max: 16 }) }) }
const mesh = { ...ops.waku_mesh, ok: obj({ frames: arr(frame, { max: 100 }) }) }

// The current server copy binds the selection to a particular loopback
// client and signed-in UID. A stale selection must be reviewed again.
export async function wakuChoices(account: AccountSession, signal: AbortSignal) {
  const session = account.lifetime.sessionMark()
  const until = AbortSignal.any([signal, session])
  until.throwIfAborted()
  const result = await sendTo(account, operation(list, { signal: until, timeoutMs: 10000 }))
  until.throwIfAborted()
  return result.nodes
}

// Choosing the node creates a local, one-hour approval. Neither subscription
// nor polling starts before the separate relay switch in the peer dialog.
export function chooseWakuNode(account: AccountSession, selected: Choice, ended: () => void) {
  const parsed = choice.parse(selected)
  if (!parsed.ok) return null
  const node = Object.freeze(parsed.value)
  const session = account.lifetime.sessionMark()
  const grant = new AbortController()
  let held: { signal: AbortSignal; handle: string } | undefined

  function call(
    handle: string,
    action: 'subscribe' | 'poll' | 'push' | 'close',
    signal: AbortSignal,
    topics: string[] = [],
    packet?: Infer<typeof frame>
  ) {
    signal.throwIfAborted()
    return sendTo(
      account,
      operation(mesh, {
        body: { node, action, handle, consent: action !== 'close', topics, frame: packet ?? null },
        signal,
        keepalive: action === 'close',
        timeoutMs: 25000,
      })
    )
  }

  return bindWakuNode(account, {
    session,
    revoked: grant.signal,
    cluster: node.cluster,
    expiresAt: account.time.now() + 3600000,
    authorized: () => !grant.signal.aborted,
    released: ended,
    async filter(topics, receive, signal) {
      if (held || signal.aborted || topics.length > 2) return false
      const handle = randomHex(16)
      held = { signal, handle }
      let cancel: (() => void) | undefined
      const stop = () => {
        cancel?.()
        if (held?.handle === handle) held = undefined
        // Never issue the cleanup under a later sign-in. A lost browser
        // leaves a short idle lease which the server reaps independently.
        if (!session.aborted && account.lifetime.sessionMark() === session)
          void call(handle, 'close', session).catch(() => {})
      }
      signal.addEventListener('abort', stop, { once: true })
      const poll = async () => {
        try {
          const result = await call(handle, 'poll', signal)
          for (const item of result.frames) {
            if (signal.aborted) return
            if (!topics.includes(item.topic)) continue
            const bytes = fromBase64(item.payload)
            if (toBase64(bytes) === item.payload) receive(item.topic, bytes)
          }
          if (!signal.aborted) cancel = account.time.after(5000, () => void poll())
        } catch {
          if (!signal.aborted) grant.abort()
        }
      }
      await call(handle, 'subscribe', signal, [...topics])
      if (signal.aborted) return false
      cancel = account.time.after(1000, () => void poll())
      return true
    },
    async lightpush(topic, bytes, signal) {
      if (!held || signal !== held.signal || signal.aborted) return false
      await call(held.handle, 'push', signal, [], { topic, payload: toBase64(bytes) })
      return !signal.aborted
    },
  })
}
