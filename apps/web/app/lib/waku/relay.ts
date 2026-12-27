import type { AccountSession } from '../client/session'
import { digestHex } from '../sha256'

// Local capabilities of an already authenticated, explicitly selected private
// node. The host owns admission, the account's network route and protocol I/O.
// It must revoke on a change of route, consent or authority, and unsubscribe
// on abort. No URLs, cookies, account tokens or keys pass through this API.
export interface WakuNode {
  readonly session: AbortSignal
  readonly revoked: AbortSignal
  readonly cluster: number
  readonly expiresAt: number
  authorized(): boolean
  released?(): void
  filter(
    topics: readonly string[],
    receive: (topic: string, payload: Uint8Array) => void,
    signal: AbortSignal
  ): Promise<boolean>
  lightpush(topic: string, payload: Uint8Array, signal: AbortSignal): Promise<boolean>
}

export interface WakuMesh {
  publish(frame: Uint8Array): Promise<boolean>
  close(): void
}

interface Scope {
  account: AccountSession
  relay: true
  // Only routes derived locally from this room's current and overlapping salts.
  topics: readonly string[]
  // Check the live ACL and open with the authorized sender's mesh reader.
  // This is mandatory in both directions, even for a matching short route.
  // Only a successfully opened frame yields PeerMeshKey.topic().
  accepts(frame: Uint8Array): string | undefined | null
  receive(frame: Uint8Array): void | Promise<void>
  // Aborted on scope, membership, identity, key or relay-consent change.
  signal: AbortSignal
}

const MINUTE = 60_000
const DAY = 1440 * MINUTE
const EPOCH = 1_767_225_600_000 // crates/mesh::frame::EPOCH_UNIX
const TOPIC = /^\/rchat\/1\/m-[0-9a-f]{8}-(0|[1-9][0-9]{0,4})\/proto$/

function validDay(topic: string, now: number) {
  const match = TOPIC.exec(topic)
  if (!match) return false
  const day = Number(match[1])
  const today = Math.floor((now - EPOCH) / DAY)
  return day === today || day === today - 1
}

interface Binding {
  node: WakuNode
  valid(): boolean
  signal: AbortSignal
  stop(): void
  topics: number
  pushes: number[]
  pending: Set<string>
  sent: Set<string>
}

// A stopped subscription must also unblock its caller if the node is still
// waiting for a response. The provider gets the same signal for its own I/O.
async function untilStopped(signal: AbortSignal, request: Promise<boolean>) {
  let cancel = () => {}
  const stopped = new Promise<boolean>(resolve => {
    cancel = () => resolve(false)
    if (signal.aborted) cancel()
    else signal.addEventListener('abort', cancel, { once: true })
  })
  try {
    return (await Promise.race([request, stopped])) === true && !signal.aborted
  } finally {
    signal.removeEventListener('abort', cancel)
  }
}

function approved(node: WakuNode) {
  try {
    return node.authorized() === true
  } catch {
    return false
  }
}

// One binding per account session. A new node cannot inherit the old node's
// filters, including those still being set up when it was replaced.
export function wakuAccounts() {
  const bindings = new WeakMap<AccountSession, Binding>()

  function bindWakuNode(account: AccountSession, node: WakuNode) {
    const { session, cluster, expiresAt } = node
    const duration = expiresAt - account.time.now()
    if (
      !Number.isSafeInteger(cluster) ||
      cluster < 0 ||
      cluster === 1 ||
      cluster > 65535 ||
      !Number.isSafeInteger(expiresAt) ||
      duration <= 0 ||
      duration > 60 * MINUTE
    )
      return null

    const owner = account.id
    const site = account.store.getState().instance?.id
    const stopped = new AbortController()
    const signal = AbortSignal.any([stopped.signal, session, node.revoked])
    const stop = () => stopped.abort()
    const valid = () => {
      const { me, token, guest, instance, e2ee, settings } = account.store.getState()
      const current =
        !signal.aborted &&
        session === account.lifetime.sessionMark() &&
        account.mode === 'shown' &&
        account.id === owner &&
        !!site &&
        site === instance?.id &&
        !!me &&
        !!token &&
        !guest &&
        settings.p2p === true &&
        !e2ee.device?.shared &&
        cluster === node.cluster &&
        account.time.now() < expiresAt &&
        approved(node)
      if (!current) stop()
      return current
    }
    if (!valid()) return null

    bindings.get(account)?.stop()
    const binding: Binding = {
      node,
      valid,
      stop,
      signal,
      topics: 0,
      pushes: [],
      pending: new Set(),
      sent: new Set(),
    }
    bindings.set(account, binding)
    const cancel = account.time.after(duration, stop)
    const unwatch = account.store.subscribe(valid)
    signal.addEventListener(
      'abort',
      () => {
        if (bindings.get(account) === binding) bindings.delete(account)
        unwatch()
        cancel()
        node.released?.()
      },
      { once: true }
    )
    return stop
  }

  function wakuMeshAvailable(account: AccountSession) {
    return bindings.get(account)?.valid() === true
  }

  async function openWakuMesh(scope: Scope): Promise<WakuMesh | null> {
    const binding = bindings.get(scope.account)
    if (!binding || scope.relay !== true || scope.signal.aborted || !binding.valid()) return null
    return subscribe(binding, scope)
  }

  return { bindWakuNode, wakuMeshAvailable, openWakuMesh }
}

async function subscribe(binding: Binding, scope: Scope): Promise<WakuMesh | null> {
  const { time } = scope.account
  if (!scope.topics.length || scope.topics.length > 1000) return null
  const topics = new Set(scope.topics)
  if (topics.size + binding.topics > 1000) return null
  for (const topic of topics) if (!validDay(topic, time.now())) return null

  const closed = new AbortController()
  const close = () => closed.abort()
  const signal = AbortSignal.any([binding.signal, scope.signal, closed.signal])
  const live = () => !signal.aborted && scope.relay === true && binding.valid()
  const seen = new Set<string>()
  // Retire yesterday's filters at the next UTC boundary. Only the owner
  // can supply the next day's topics after a fresh membership check.
  const rollover = time.after(DAY - ((time.now() - EPOCH) % DAY), binding.stop)
  binding.topics += topics.size
  signal.addEventListener(
    'abort',
    () => {
      binding.topics -= topics.size
      seen.clear()
      rollover()
    },
    { once: true }
  )

  // Copy at the boundary. Neither a mutable radio buffer nor the reader may
  // change the payload between authentication and Lightpush.
  function check(input: Uint8Array, claimed?: string) {
    if (!live() || !(input instanceof Uint8Array) || input.length < 43 || input.length > 219)
      return null
    const frame = new Uint8Array(input)
    // Same v1 P2P text restriction as mesh_serial/peer. An acknowledgement,
    // hosted post or clear event is never an eligible payload.
    if (frame[0] !== 0x61) return null
    const id = digestHex(frame)
    if (seen.has(id) || binding.pending.has(id) || binding.sent.has(id)) return null
    const topic = scope.accepts(frame.slice())
    if (!topic || !topics.has(topic) || !validDay(topic, time.now()) || !live()) return null
    if (claimed !== undefined && claimed !== topic) return null
    return { topic, frame, id }
  }

  function remember(id: string) {
    if (seen.size >= 4096) seen.delete(seen.values().next().value!)
    seen.add(id)
  }

  let listening = false
  async function incoming(topic: string, bytes: Uint8Array) {
    if (!listening || !topics.has(topic)) return
    try {
      const packet = check(bytes, topic)
      if (!packet) return
      remember(packet.id)
      await scope.receive(packet.frame)
    } catch {
      // Untrusted filter input cannot tear down the radio or P2P session.
    }
  }

  async function publish(input: Uint8Array) {
    try {
      const packet = check(input)
      if (!packet) return false
      const { topic, frame, id } = packet
      const now = time.elapsed()
      binding.pushes = binding.pushes.filter(at => at > now - MINUTE)
      if (binding.pushes.length >= 60 || binding.pending.size >= 8) return false
      binding.pushes.push(now)
      binding.pending.add(id)
      try {
        const sent = await untilStopped(signal, binding.node.lightpush(topic, frame, signal))
        if (!sent || !live()) return false
        // At most 60 pushes/minute during the one-hour grant.
        binding.sent.add(id)
        return true
      } finally {
        binding.pending.delete(id)
      }
    } catch {
      return false
    }
  }

  try {
    if (
      (await untilStopped(signal, binding.node.filter([...topics], incoming, signal))) &&
      live()
    ) {
      listening = true
      return { publish, close }
    }
  } catch {
    // The regular peer session and radio remain available without Waku.
  }
  close()
  return null
}
