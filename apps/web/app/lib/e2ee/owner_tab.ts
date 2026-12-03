// One MLS owner per device: every tab of a browser profile shares the device's encryption state,
// and only one worker ever runs MLS for it. Where a shared worker exists, every tab talks to it.
// Otherwise the tab holding the Web Lock `rchat-e2ee-<key>` runs the worker, and the others send
// it their calls over the BroadcastChannel of the same name; when that tab goes, the next one in
// line takes the lock and runs the calls still waiting, once more.
import type { ChannelLike, LockLike } from '../p2p/leader'

export interface Owner {
  call<T>(method: string, args: unknown[]): Promise<T>
  isOwner(): boolean
  close(): void
}

// A worker, or a shared worker's port: requests `{e2ee: {id, method, args}}` in, answers
// `{e2ee: {id, ok, value}}` or `{e2ee: {id, ok: false, error}}` out.
export interface PortLike {
  postMessage: (msg: unknown) => void
  onmessage: ((e: { data: unknown }) => void) | null
  close: () => void
}

export interface OwnerEnv {
  locks: LockLike | null
  channel: (name: string) => ChannelLike | null
  // The port of the shared worker named `name`, where shared workers exist.
  shared?: (name: string) => PortLike | null
  // A new worker, which `init` starts first.
  worker: () => PortLike
  // The first request each worker gets, before any call.
  init?: { method: string; args: unknown[] }
}

export const MOVED = 'The encryption worker moved. Try again.'
export const CLOSED = 'Encryption closed on this tab'

interface Answer {
  id: number
  ok: boolean
  value?: unknown
  error?: string
}

const isAnswer = (m: unknown): m is { e2ee: Answer } =>
  typeof m === 'object' &&
  m !== null &&
  typeof (m as { e2ee?: { id?: unknown } }).e2ee?.id === 'number'

// Calls into one worker port, matched to their answers by id.
const rpc = (port: PortLike) => {
  let next = 0
  const waiting = new Map<number, { ok: (v: unknown) => void; fail: (e: Error) => void }>()
  port.onmessage = e => {
    if (!isAnswer(e.data)) return
    const { id, ok, value, error } = e.data.e2ee
    const w = waiting.get(id)
    if (!w) return
    waiting.delete(id)
    if (ok) w.ok(value)
    else w.fail(new Error(error ?? 'Encryption failed'))
  }
  return {
    call: (method: string, args: unknown[]) =>
      new Promise<unknown>((ok, fail) => {
        const id = (next += 1)
        waiting.set(id, { ok, fail })
        port.postMessage({ e2ee: { id, method, args } })
      }),
    close: () => {
      for (const w of waiting.values()) w.fail(new Error(CLOSED))
      waiting.clear()
      port.close()
    },
  }
}

type Rpc = ReturnType<typeof rpc>

const started = (port: PortLike, init: OwnerEnv['init']) => {
  const r = rpc(port)
  const ready = init ? r.call(init.method, init.args) : Promise.resolve()
  ready.catch(() => {})
  return {
    call: (method: string, args: unknown[]) => ready.then(() => r.call(method, args)),
    close: r.close,
  }
}

// The messages tabs send each other on the channel.
type Note =
  | { t: 'call'; id: string; from: string; method: string; args: unknown[] }
  | { t: 'reply'; id: string; to: string; ok: boolean; value?: unknown; error?: string }
  | { t: 'owner' }

interface Pending {
  method: string
  args: unknown[]
  ok: (v: unknown) => void
  fail: (e: Error) => void
  tries: number
}

const tabId = () => crypto.getRandomValues(new Uint32Array(2)).join('-')

export const webOwnerEnv = (worker: () => PortLike, init?: OwnerEnv['init']): OwnerEnv => ({
  locks:
    typeof navigator !== 'undefined' && navigator.locks
      ? (navigator.locks as unknown as LockLike)
      : null,
  channel: name =>
    typeof BroadcastChannel === 'undefined'
      ? null
      : (new BroadcastChannel(name) as unknown as ChannelLike),
  worker,
  init,
})

// The owner of the device `key` for this tab. It resolves once this tab knows whether it runs
// the worker or another tab does.
export async function ownerFor(key: string, env: OwnerEnv): Promise<Owner> {
  const name = `rchat-e2ee-${key}`
  const port = env.shared?.(name) ?? null
  if (port) {
    const shared = started(port, env.init)
    return {
      call: <T>(method: string, args: unknown[]) => shared.call(method, args) as Promise<T>,
      isOwner: () => true,
      close: shared.close,
    }
  }
  const me = tabId()
  const bc = env.channel(name)
  const pending = new Map<string, Pending>()
  let worker: Rpc | null = null
  let release: (() => void) | null = null
  let closed = false
  let count = 0

  const runHere = (id: string, p: Pending) => {
    if (!worker) return
    pending.delete(id)
    worker.call(p.method, p.args).then(p.ok, p.fail)
  }
  const send = (id: string, p: Pending) => {
    if (worker) return runHere(id, p)
    if (!bc) return p.fail(new Error(MOVED))
    bc.postMessage({ t: 'call', id, from: me, method: p.method, args: p.args } satisfies Note)
  }
  // Calls sent to an owner that went: each goes once more, to the new one.
  const again = () => {
    for (const [id, p] of pending) {
      if (p.tries >= 2) {
        pending.delete(id)
        p.fail(new Error(MOVED))
        continue
      }
      p.tries += 1
      send(id, p)
    }
  }
  if (bc)
    bc.onmessage = e => {
      const note = e.data as Note
      if (note.t === 'call' && worker) {
        // A call this tab can no longer finish is left to the next owner.
        const answer = (ok: boolean, value?: unknown, error?: string) => {
          if (closed) return
          bc.postMessage({
            t: 'reply',
            id: note.id,
            to: note.from,
            ok,
            value,
            error,
          } satisfies Note)
        }
        worker.call(note.method, note.args).then(
          v => answer(true, v),
          (err: unknown) =>
            answer(false, undefined, err instanceof Error ? err.message : String(err))
        )
      } else if (note.t === 'reply' && note.to === me) {
        const p = pending.get(note.id)
        if (!p) return
        pending.delete(note.id)
        if (note.ok) p.ok(note.value)
        else p.fail(new Error(note.error ?? 'Encryption failed'))
      } else if (note.t === 'owner' && !worker) again()
    }

  let decided: () => void = () => {}
  const known = new Promise<void>(r => (decided = r))
  const lead = () => {
    worker = started(env.worker(), env.init)
    bc?.postMessage({ t: 'owner' } satisfies Note)
    decided()
    again()
  }
  if (!env.locks) lead()
  else {
    const locks = env.locks
    void locks
      .request(name, { ifAvailable: true }, async lock => {
        if (!lock) return
        if (closed) return
        lead()
        await new Promise<void>(r => (release = r))
      })
      .then(() => {
        if (worker || closed) return
        decided()
        void locks
          .request(name, {}, async () => {
            if (closed) return
            lead()
            await new Promise<void>(r => (release = r))
          })
          .catch(() => {})
      })
      .catch(() => decided())
  }
  await known
  return {
    call: <T>(method: string, args: unknown[]) =>
      new Promise<T>((ok, fail) => {
        if (closed) return fail(new Error(CLOSED))
        const id = `${me}:${(count += 1)}`
        const p: Pending = { method, args, ok: ok as (v: unknown) => void, fail, tries: 1 }
        pending.set(id, p)
        send(id, p)
      }),
    isOwner: () => worker !== null,
    close: () => {
      if (closed) return
      closed = true
      worker?.close()
      worker = null
      for (const p of pending.values()) p.fail(new Error(CLOSED))
      pending.clear()
      bc?.close()
      release?.()
      release = null
    },
  }
}
