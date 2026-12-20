import type {
  ServerCommand,
  RoleCommand,
  RoleFacts,
  ServerRoleWrite,
  ServerFacts,
  ServerResolution,
  LayoutCommand,
  LayoutFacts,
  LayoutResolution,
  PermissionCommand,
  PermissionFacts,
  PermissionResolution,
} from './bindings'
import { answer, core, p2pModule, ready } from './core_load'

// The keys must name real two-argument Rust exports. Their arguments and
// results are generated together from the serde types of each operation.
interface Commands {
  serverCommand: [ServerCommand, ServerFacts, ServerResolution]
  serverLayout: [LayoutCommand, LayoutFacts, LayoutResolution]
  serverPermissions: [PermissionCommand, PermissionFacts, PermissionResolution]
}

export type Method = keyof Commands
export type Intent<M extends Method> = Commands[M][0]
export type Facts<M extends Method> = Commands[M][1]
export type Resolution<M extends Method> = Commands[M][2]

// Each room keeps its own lock on the page. Only the affected registers and
// intent travel to the identity worker, with a private reply port per request.
export interface CommandJob<M extends Method = Method> {
  base: string
  compiled?: WebAssembly.Module
  commandPort: MessagePort
  method: M
  request: Intent<M>
  facts: Facts<M>
}

export function resolveCommand<M extends Method>(method: M, request: Intent<M>, facts: Facts<M>) {
  return answer<Resolution<M>>(core()[method](JSON.stringify(request), JSON.stringify(facts)))
}

export interface RoleJob extends Pick<CommandJob, 'base' | 'compiled' | 'commandPort'> {
  method: 'serverRole'
  request: RoleCommand
  facts: RoleFacts
}
export type RolePlan =
  | { Err: NonNullable<ReturnType<ServerRoleWrite['refusal']>> }
  | { Ok: { kind: string; target?: string } }
export interface Signing {
  seen?: Record<string, number>
  signedMs: number
}

export function planRole(request: RoleCommand, facts: RoleFacts) {
  const draft = new (core().ServerRoleWrite)(JSON.stringify(request), JSON.stringify(facts))
  try {
    const refusal = draft.refusal()
    const plan: RolePlan = refusal
      ? { Err: refusal }
      : { Ok: { kind: draft.kind(), target: draft.target() } }
    return {
      plan,
      content: ({ seen, signedMs }: Signing) =>
        answer<Record<string, unknown>>(draft.content(JSON.stringify(seen), signedMs)),
      close: () => draft.free(),
    }
  } catch (e) {
    draft.free()
    throw e
  }
}

// The final membership watermark and signing time are available only once
// the device lock is held. Keep the Rust draft here until that reply or a
// cancellation, never send a Wasm handle or a private key across the port.
async function serveRole({ request, facts, commandPort }: RoleJob) {
  const draft = planRole(request, facts)
  try {
    commandPort.postMessage(draft.plan)
    if ('Err' in draft.plan) return
    const signed = await new Promise<Signing | null>(resolve => {
      commandPort.onmessage = ({ data }: MessageEvent<Signing | null>) => resolve(data)
      commandPort.onmessageerror = () => resolve(null)
    })
    if (signed) commandPort.postMessage(draft.content(signed))
  } finally {
    draft.close()
  }
}

export async function serveCommand(job: CommandJob | RoleJob) {
  const { commandPort } = job
  try {
    await ready(p2pModule(job.base, undefined, job.compiled))
    if (job.method === 'serverRole') await serveRole(job)
    else commandPort.postMessage(resolveCommand(job.method, job.request, job.facts))
  } catch {
    // Local resolution on the page can recover a failed worker load.
    commandPort.postMessage(null)
  } finally {
    commandPort.close()
  }
}
