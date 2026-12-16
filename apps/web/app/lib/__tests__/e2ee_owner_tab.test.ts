import { describe, expect, test } from 'bun:test'
import type { ChannelLike, LockLike } from '../p2p/leader'
import { refusedAgain, statusOf } from '../api_errors'
import { ownerFor, type OwnerEnv, type PortLike } from '../e2ee/owner_tab'

const tick = () => new Promise(r => setTimeout(r, 0))

// Web Locks with exclusive locks granted in request order.
const fakeLocks = (): LockLike & { requested: number } => {
  const held = new Set<string>()
  const queues = new Map<string, (() => void)[]>()
  const grant = (name: string, cb: (lock: unknown) => Promise<unknown>) =>
    new Promise<unknown>((resolve, reject) => {
      held.add(name)
      cb({ name }).then(v => {
        held.delete(name)
        const next = queues.get(name)?.shift()
        if (next) queueMicrotask(next)
        resolve(v)
      }, reject)
    })
  const locks = {
    requested: 0,
    request(
      name: string,
      opts: { ifAvailable?: boolean },
      cb: (lock: unknown) => Promise<unknown>
    ) {
      locks.requested += 1
      if (!held.has(name)) return grant(name, cb)
      if (opts.ifAvailable) return cb(null)
      return new Promise<unknown>((resolve, reject) => {
        const q = queues.get(name) ?? []
        q.push(() => void grant(name, cb).then(resolve, reject))
        queues.set(name, q)
      })
    },
  }
  return locks
}

const fakeChannels = () => {
  const open = new Set<{ name: string; ch: ChannelLike }>()
  return (name: string): ChannelLike => {
    const ch: ChannelLike = {
      onmessage: null,
      postMessage: msg => {
        for (const o of open)
          if (o.name === name && o.ch !== ch)
            queueMicrotask(() => o.ch.onmessage?.({ data: structuredClone(msg) }))
      },
      close: () => {
        for (const o of open) if (o.ch === ch) open.delete(o)
      },
    }
    open.add({ name, ch })
    return ch
  }
}

// Workers that answer `who` with their number and never answer `hang` when told to.
const fakeWorkers = (hangIn: number[] = []) => {
  const made: number[] = []
  const worker = (): PortLike => {
    const n = made.length + 1
    made.push(n)
    const port: PortLike = {
      onmessage: null,
      postMessage: m => {
        const { id, method } = (m as { e2ee: { id: number; method: string } }).e2ee
        if (method === 'hang' && hangIn.includes(n)) return
        queueMicrotask(() => port.onmessage?.({ data: { e2ee: { id, ok: true, value: n } } }))
      },
      close: () => {},
    }
    return port
  }
  return { made, worker }
}

const envOf = (
  locks: LockLike,
  channel: (n: string) => ChannelLike,
  worker: () => PortLike
): OwnerEnv => ({ locks, channel, worker, init: { method: 'start', args: [] } })

describe('one MLS owner per device', () => {
  test('two tabs elect one owner and the other calls into its worker', async () => {
    const locks = fakeLocks()
    const channel = fakeChannels()
    const w = fakeWorkers()
    const a = await ownerFor('dev', envOf(locks, channel, w.worker))
    const b = await ownerFor('dev', envOf(locks, channel, w.worker))
    expect(a.isOwner()).toBe(true)
    expect(b.isOwner()).toBe(false)
    expect(await b.call<number>('who', [])).toBe(1)
    expect(await a.call<number>('who', [])).toBe(1)
    expect(w.made).toEqual([1])
    a.close()
    b.close()
  })

  test('when the owner closes, the next tab takes over and retries its waiting call once', async () => {
    const locks = fakeLocks()
    const channel = fakeChannels()
    const w = fakeWorkers([1])
    const a = await ownerFor('dev', envOf(locks, channel, w.worker))
    const b = await ownerFor('dev', envOf(locks, channel, w.worker))
    const waiting = b.call<number>('hang', [])
    await tick()
    a.close()
    expect(await waiting).toBe(2)
    expect(b.isOwner()).toBe(true)
    expect(w.made).toEqual([1, 2])
    b.close()
  })

  test('a third tab follows the new owner', async () => {
    const locks = fakeLocks()
    const channel = fakeChannels()
    const w = fakeWorkers()
    const a = await ownerFor('dev', envOf(locks, channel, w.worker))
    const b = await ownerFor('dev', envOf(locks, channel, w.worker))
    const c = await ownerFor('dev', envOf(locks, channel, w.worker))
    a.close()
    await tick()
    await tick()
    expect([b.isOwner(), c.isOwner()]).toEqual([true, false])
    expect(await c.call<number>('who', [])).toBe(2)
    b.close()
    c.close()
  })

  test('with a shared worker every tab uses it', async () => {
    const locks = fakeLocks()
    const w = fakeWorkers()
    let ports = 0
    const shared = fakeWorkers()
    const env: OwnerEnv = {
      ...envOf(locks, fakeChannels(), w.worker),
      shared: () => {
        ports += 1
        return shared.worker()
      },
    }
    const a = await ownerFor('dev', env)
    const b = await ownerFor('dev', env)
    expect(await a.call<number>('who', [])).toBe(1)
    expect(await b.call<number>('who', [])).toBe(2)
    expect(ports).toBe(2)
    expect(w.made).toEqual([])
    expect(locks.requested).toBe(0)
  })
})

describe("the owner's worker reaches the instance through its page", () => {
  // A worker whose `remote` call asks the page for route `who` and answers with what it was
  // told, and tells the page news on the way.
  const askingWorker = () => {
    const port: PortLike = {
      onmessage: null,
      postMessage: m => {
        const msg = (m as { e2ee: Record<string, unknown> }).e2ee
        const told = msg.told as
          { id: number; ok: boolean; value?: unknown; error?: string; status?: number } | undefined
        if (told) {
          const out = told.ok
            ? { id: told.id, ok: true, value: told.value }
            : { id: told.id, ok: false, error: told.error, status: told.status, data: null }
          queueMicrotask(() => port.onmessage?.({ data: { e2ee: out } }))
          return
        }
        const { id, method, args } = msg as { id: number; method: string; args: unknown[] }
        if (method !== 'remote') {
          queueMicrotask(() => port.onmessage?.({ data: { e2ee: { id, ok: true, value: 0 } } }))
          return
        }
        queueMicrotask(() => {
          port.onmessage?.({ data: { e2ee: { event: { kind: 'news', id } } } })
          port.onmessage?.({ data: { e2ee: { ask: { id, route: 'who', args } } } })
        })
      },
      close: () => {},
    }
    return port
  }

  test('requests answer through the page and refusals keep their status in every tab', async () => {
    const locks = fakeLocks()
    const channel = fakeChannels()
    const events: unknown[] = []
    const asked: unknown[][] = []
    const page = {
      ask: async (route: string, args: unknown[]) => {
        asked.push([route, ...args])
        if (args[0] === 'no') throw refusedAgain('Wrong password', 403, { error: 'Wrong password' })
        return { route, args }
      },
      event: (ev: unknown) => void events.push(ev),
    }
    const a = await ownerFor('dev', { ...envOf(locks, channel, askingWorker), page })
    const b = await ownerFor('dev', envOf(locks, channel, askingWorker))
    expect(a.isOwner()).toBe(true)
    expect(await b.call('remote', ['yes'])).toEqual({ route: 'who', args: ['yes'] })
    expect(events.length).toBe(1)
    const refused = await b.call('remote', ['no']).catch((e: unknown) => e)
    expect(statusOf(refused)).toBe(403)
    expect(refused instanceof Error && refused.message).toBe('Wrong password')
    const own = await a.call('remote', ['no']).catch((e: unknown) => e)
    expect(statusOf(own)).toBe(403)
    expect(asked).toEqual([
      ['who', 'yes'],
      ['who', 'no'],
      ['who', 'no'],
    ])
    a.close()
    b.close()
  })
})
