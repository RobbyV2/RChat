import { describe, expect, test } from 'bun:test'
import type { HostReply, HostRequest, WorkerLike } from '../p2p/resolve_host'
import { PeerWorkers } from '../p2p/peer_workers'
import { roomPort, serveRoomPort, type RoomJob } from '../p2p/room_port'
import { WorkerPool } from '../p2p/worker_pool'

// The evaluator in a pool of workers: each room stays on one worker, rooms spread over the
// workers up to the pool's size, a room whose worker is busy doesn't hold up a room on another,
// and a worker that fails loses only its own rooms.

// A worker that answers every request with its room, unless told to hold them.
class FakeWorker implements WorkerLike {
  onmessage: ((e: MessageEvent) => void) | null = null
  onerror: ((e: unknown) => void) | null = null
  held: HostRequest[] = []
  hold = false
  seen: HostRequest[] = []
  stopped = false
  postMessage(m: unknown) {
    const r = m as HostRequest
    this.seen.push(r)
    if (r.op === 'rules' || r.op === 'local' || r.op === 'drop') return
    if (this.hold) this.held.push(r)
    else this.answer(r)
  }
  answer(r: HostRequest) {
    queueMicrotask(() =>
      this.onmessage?.({
        data: { id: r.id, ok: [(r as { room: string }).room] },
      } as MessageEvent<HostReply>)
    )
  }
  release() {
    this.hold = false
    for (const r of this.held.splice(0)) this.answer(r)
  }
  terminate() {
    this.stopped = true
  }
}

const pool = (size: number) => {
  const made: FakeWorker[] = []
  const p = new WorkerPool(() => {
    const w = new FakeWorker()
    made.push(w)
    return w
  }, size)
  return { p, made }
}

describe('evaluator workers', () => {
  test('a large restore crosses in pieces before the next request, with every row in order', async () => {
    const { port1, port2 } = new MessageChannel()
    const host = roomPort(port1, () => {})
    try {
      const seen: unknown[] = []
      let parts = 0
      port2.addEventListener('message', ({ data }) => {
        if (data.part) parts++
      })
      serveRoomPort(port2, (request, post) => {
        seen.push(request)
        post({ id: request.id, ok: true })
      })
      const restored = {
        op: 'load',
        room: 'A',
        id: 1,
        acl: Array.from({ length: 10000 }, (_, i) => ({ id: String(i) })),
        contents: [{ id: 'one' }],
        check: [],
        evicted: ['two'],
        bodiless: ['three'],
        ev: { cached: true },
      }
      const second = { op: 'delta', room: 'A', id: 2 }
      const third = {
        ...restored,
        id: 3,
        room: 'B',
        acl: [],
        contents: Array.from({ length: 500 }, (_, i) => ({ id: String(i) })),
      }
      const done = new Promise<void>(resolve => {
        host.onmessage = ({ data }) => {
          if (data.id === 3) resolve()
        }
      })
      host.postMessage(restored)
      host.postMessage(second)
      host.postMessage(third)
      await done
      expect(parts).toBeGreaterThan(2)
      expect(seen).toEqual([restored, second, third])
    } finally {
      host.terminate()
      port2.close()
    }
  })

  test('one identity worker starts both evaluators and lives until the last one stops', async () => {
    const ports = new Map<number, MessagePort>()
    let started = 0
    let stopped = 0
    const workers = new PeerWorkers(() => {
      started++
      return {
        postMessage(m: RoomJob) {
          if (!('evaluator' in m)) return
          const { evaluator: id, port } = m
          if (!port) {
            ports.get(id)?.close()
            ports.delete(id)
            return
          }
          ports.set(id, port)
          serveRoomPort(port, (request, post) => {
            if (request.op === 'display') post({ id: request.id, ok: [request.room] })
          })
        },
        terminate() {
          stopped++
        },
      } as unknown as Worker
    })
    const pool = new WorkerPool(() => workers.evaluator(), 2)
    try {
      expect(await pool.display('A', [])).toEqual(['A'] as never)
      expect(await pool.display('B', [])).toEqual(['B'] as never)
      expect(started).toBe(1)
      expect(ports.size).toBe(2)
      expect(stopped).toBe(0)
    } finally {
      pool.stop()
    }
    expect(ports.size).toBe(0)
    expect(stopped).toBe(1)
  })

  test('rooms spread over the workers and stay on theirs', async () => {
    const { p, made } = pool(2)
    for (const room of ['A', 'B', 'C', 'D', 'A', 'B'])
      expect(await p.display(room, [])).toEqual([room] as never)
    expect(made.length).toBe(2)
    expect(p.rooms()).toEqual([
      ['A', 'C'],
      ['B', 'D'],
    ])
    // Every worker loads the rules first.
    for (const w of made) expect(w.seen[0].op).toBe('rules')
  })

  test('a slow room does not delay another room', async () => {
    const { p, made } = pool(2)
    await p.display('A', [])
    await p.display('B', [])
    made[0].hold = true
    const order: string[] = []
    const a = p.display('A', []).then(() => order.push('A'))
    const b = p.display('B', []).then(() => order.push('B'))
    await b
    expect(order).toEqual(['B'])
    made[0].release()
    await a
    expect(order).toEqual(['B', 'A'])
  })

  test('a lost worker reloads only its rooms', async () => {
    const { p, made } = pool(2)
    const lost: string[][] = []
    p.onLost = rooms => lost.push(rooms)
    await p.display('A', [])
    await p.display('B', [])
    await p.display('C', [])
    made[0].hold = true
    made[1].hold = true
    const a = p.display('A', []).then(
      () => 'done',
      (e: Error) => e.message
    )
    const b = p.display('B', [])
    made[0].onerror?.(new Error('out of memory'))
    expect(lost).toEqual([['A', 'C']])
    expect(await a).toBe('acl host lost')
    expect(made[0].stopped).toBe(true)
    made[1].release()
    expect(await b).toEqual(['B'] as never)
    // The lost rooms are served in this thread from then on; a new room gets a new worker.
    expect(await p.display('D', [])).toEqual(['D'] as never)
    expect(made.length).toBe(3)
  })

  test('workers made in all stay bounded when they keep failing', async () => {
    const { p, made } = pool(1)
    for (const room of ['A', 'B', 'C', 'D']) {
      await p.display(room, []).catch(() => {})
      made.at(-1)!.onerror?.(new Error('no rules'))
    }
    expect(made.length).toBe(2)
  })
})
