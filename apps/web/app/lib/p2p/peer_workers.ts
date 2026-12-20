import { rulesBase } from '../perms_load'
import { postWithCore } from './core_load'
import type { WorkerLike } from './resolve_host'
import { roomPort, type RoomJob, type RoomError } from './room_port'
import { Session, realClock, type SessionOpts } from './session'
import { PortSession } from './session_host'
import type { SessionJob } from './session_port'

const makeWorker = () => new Worker(new URL('./p2p.worker.ts', import.meta.url), { type: 'module' })

// One lazy worker per running identity. Sessions share it and room evaluators
// run in its children. Each engine has its own port and lifetime.
export class PeerWorkers {
  private worker: Worker | null = null
  private sessions = new Set<PortSession>()
  private evaluators = new Map<number, WorkerLike>()
  private seq = 0
  private failed = false

  constructor(private make = makeWorker) {}

  private owner() {
    if (this.worker) return this.worker
    const worker = this.make()
    worker.onerror = worker.onmessageerror = () => {
      if (this.worker === worker) this.lost()
    }
    worker.onmessage = ({ data }: MessageEvent<RoomError>) => {
      if (this.worker === worker) this.evaluators.get(data.lostEvaluator)?.onerror?.(data)
    }
    this.worker = worker
    return worker
  }

  open(opts: SessionOpts): Session {
    if (
      this.failed ||
      (opts.clock && opts.clock !== realClock) ||
      typeof window === 'undefined' ||
      typeof Worker === 'undefined' ||
      typeof MessageChannel === 'undefined'
    )
      return new Session(opts)
    const { port1, port2 } = new MessageChannel()
    try {
      postWithCore(this.owner(), { base: rulesBase(), sessionPort: port2 } satisfies SessionJob, [
        port2,
      ])
      const session = new PortSession(
        opts,
        port1,
        () => {
          this.sessions.delete(session)
          this.release()
        },
        () => this.lost()
      )
      this.sessions.add(session)
      return session
    } catch {
      port1.close()
      port2.close()
      this.lost()
      return new Session(opts)
    }
  }

  evaluator(): WorkerLike {
    if (this.failed || typeof MessageChannel === 'undefined')
      return this.make() as unknown as WorkerLike
    const { port1, port2 } = new MessageChannel()
    const evaluator = ++this.seq
    try {
      const owner = this.owner()
      owner.postMessage({ evaluator, port: port2 } satisfies RoomJob, [port2])
      const host = roomPort(port1, () => {
        this.evaluators.delete(evaluator)
        if (owner === this.worker) owner.postMessage({ evaluator } satisfies RoomJob)
        this.release()
      })
      this.evaluators.set(evaluator, host)
      return host
    } catch {
      port1.close()
      port2.close()
      this.release()
      return this.make() as unknown as WorkerLike
    }
  }

  private lost() {
    this.failed = true
    this.worker?.terminate()
    this.worker = null
    for (const session of this.sessions) session.lost()
    for (const host of this.evaluators.values()) host.onerror?.(new Error('P2P worker closed'))
  }

  private release() {
    if (!this.sessions.size && !this.evaluators.size) {
      this.worker?.terminate()
      this.worker = null
    }
  }
}
