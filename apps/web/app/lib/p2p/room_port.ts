import type { HostReply, HostRequest, WorkerLike } from './resolve_host'

// The identity's worker starts the evaluator. Its own dedicated port keeps a
// slow room out of the way of sessions and of the pool's other evaluators.
export type RoomJob = { evaluator: number; port?: MessagePort } | { roomPort: MessagePort }
export type RoomError = { lostEvaluator: number }

type Load = Extract<HostRequest, { op: 'load' }>
type Part = Pick<Load, 'acl' | 'contents' | 'check' | 'bodiless' | 'evicted'>
type Dispatch = HostRequest | { part: Part }

const batch = 384
// A short pipeline keeps the evaluator busy without cloning a whole large
// room in one task. Three batches stay below one frame in the room benchmark.
const inFlight = 3

// A cold room can contain tens of thousands of events. Limit each synchronous
// structured clone on the page, yielding to the event loop between batches.
// The next command waits for the whole load to reach this evaluator.
export function roomPort(port: MessagePort, stop: () => void): WorkerLike {
  const queue: Dispatch[] = []
  let stopped = false
  let pending = 0
  const pump = () => {
    while (pending < inFlight && queue.length) {
      const next = queue.shift()!
      if ('part' in next) pending++
      port.postMessage(next)
    }
  }
  const worker: WorkerLike = {
    onmessage: null,
    onerror: null,
    postMessage(message) {
      if (stopped) return
      const m = message as HostRequest
      const length =
        m.op === 'load'
          ? Math.max(
              m.acl.length,
              m.contents.length,
              m.check?.length ?? 0,
              m.bodiless?.length ?? 0,
              m.evicted?.length ?? 0
            )
          : 0
      if (m.op === 'load' && length > batch) {
        const { acl, contents, check, bodiless, evicted, ...rest } = m
        for (let i = 0; i < length; i += batch) {
          queue.push({
            part: {
              acl: acl.slice(i, i + batch),
              contents: contents.slice(i, i + batch),
              check: check?.slice(i, i + batch),
              bodiless: bodiless?.slice(i, i + batch),
              evicted: evicted?.slice(i, i + batch),
            },
          })
        }
        queue.push({ ...rest, acl: [], contents: [] })
      } else queue.push(m)
      pump()
    },
    terminate() {
      if (stopped) return
      stopped = true
      queue.length = 0
      port.close()
      stop()
    },
  }
  port.onmessage = (e: MessageEvent<HostReply | 'next'>) => {
    if (stopped) return
    if (e.data === 'next') {
      pending--
      pump()
    } else worker.onmessage?.(e)
  }
  port.onmessageerror = e => worker.onerror?.(e)
  return worker
}

// Each port carries a single FIFO. Never apply a partial room or let a later
// request see a partially restored one.
export function serveRoomPort(
  port: MessagePort,
  run: (m: HostRequest, post: (reply: HostReply) => void) => void
) {
  let loading: Part | undefined
  const post = (r: HostReply) => port.postMessage(r)
  port.onmessage = ({ data }: MessageEvent<Dispatch>) => {
    if ('part' in data) {
      const part = data.part
      loading ??= { acl: [], contents: [] }
      loading.acl.push(...part.acl)
      loading.contents.push(...part.contents)
      if (part.check) (loading.check ??= []).push(...part.check)
      if (part.bodiless) (loading.bodiless ??= []).push(...part.bodiless)
      if (part.evicted) (loading.evicted ??= []).push(...part.evicted)
      port.postMessage('next')
      return
    }
    if (data.op === 'load' && loading) {
      Object.assign(data, loading)
      loading = undefined
    }
    run(data, post)
  }
}
