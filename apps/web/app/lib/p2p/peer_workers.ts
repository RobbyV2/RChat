import { rulesBase } from '../perms_load'
import { time } from '../platform/time'
import {
  resolveCommand,
  planRole,
  type RoleJob,
  type RolePlan,
  type Signing,
  type CommandJob,
  type Method,
  type Facts,
  type Intent,
  type Resolution,
} from './command_port'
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
  private commands = new Set<() => void>()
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

  private channel() {
    if (
      this.failed ||
      typeof MessageChannel === 'undefined' ||
      (this.make === makeWorker && (typeof window === 'undefined' || typeof Worker === 'undefined'))
    )
      return null
    const { port1, port2 } = new MessageChannel()
    let receive: ((reply: unknown) => void) | null = null
    const close = () => {
      if (!this.commands.delete(close)) return
      receive?.(null)
      port1.postMessage(null)
      port1.close()
      this.release()
    }
    this.commands.add(close)
    port1.onmessage = ({ data }) => receive?.(data)
    port1.onmessageerror = close
    const ask = <T>(post: () => void) =>
      new Promise<T | null>(resolve => {
        if (!this.commands.has(close)) return resolve(null)
        const cancel = time().after(10_000, close)
        receive = reply => {
          cancel()
          receive = null
          resolve(reply as T | null)
        }
        try {
          post()
        } catch {
          port2.close()
          close()
        }
      })
    return {
      open: <T>(
        args: Omit<CommandJob, 'base' | 'commandPort'> | Omit<RoleJob, 'base' | 'commandPort'>
      ) =>
        ask<T>(() =>
          postWithCore(this.owner(), { ...args, base: rulesBase(), commandPort: port2 }, [port2])
        ),
      content: (plan: Signing) => ask<Record<string, unknown>>(() => port1.postMessage(plan)),
      close,
    }
  }

  async command<M extends Method>(
    method: M,
    request: Intent<M>,
    facts: Facts<M>
  ): Promise<Resolution<M>> {
    const channel = this.channel()
    if (!channel) return resolveCommand(method, request, facts)
    try {
      // Resolution is pure. Only the caller signs and emits the resulting
      // write, exactly once even after worker loss or a late reply.
      const result = await channel.open<Resolution<M>>({ method, request, facts })
      return result ?? resolveCommand(method, request, facts)
    } finally {
      channel.close()
    }
  }

  async role(request: RoleJob['request'], facts: RoleJob['facts']) {
    const channel = this.channel()
    if (!channel) return planRole(request, facts)
    const plan = await channel.open<RolePlan>({ method: 'serverRole', request, facts })
    if (!plan) {
      channel.close()
      return planRole(request, facts)
    }
    return {
      plan,
      close: channel.close,
      content: async (signed: Signing) => {
        const result = await channel.content(signed)
        if (result) return result
        // A worker can disappear while the device lock is being acquired.
        // Re-plan on this tab only for the same action and watermark target.
        const local = planRole(request, facts)
        try {
          if (
            !('Ok' in plan) ||
            !('Ok' in local.plan) ||
            plan.Ok.kind !== local.plan.Ok.kind ||
            plan.Ok.target !== local.plan.Ok.target
          )
            throw new Error('The server change could not be resumed')
          return local.content(signed)
        } finally {
          local.close()
        }
      },
    }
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
    for (const lost of this.commands) lost()
    for (const session of this.sessions) session.lost()
    for (const host of this.evaluators.values()) host.onerror?.(new Error('P2P worker closed'))
  }

  private release() {
    if (!this.sessions.size && !this.evaluators.size && !this.commands.size) {
      this.worker?.terminate()
      this.worker = null
    }
  }
}
