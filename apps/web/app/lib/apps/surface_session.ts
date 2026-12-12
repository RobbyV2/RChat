import { askHost, type HostChoice } from '../packages/decision'
import { readCanonical, safeKey } from '../packages/value'
import { granted, type PluginGrants, type ServiceScope } from '../plugins/grants'
import type { ServicePackage } from '../plugins/package'
import { egress } from '../plugins/perm_text'
import { satisfiesVersion } from '../plugins/version'
import { int, jsonObject, obj, record, str, tagged, type Infer } from '../schema'
import type { createViewing, ViewingTarget } from '../viewing'
import { invalidLine, notFound, offAccount, rate, type Refusal } from './reasons'

const identifier = str({ max: 40 }).refine(
  s => /^[a-z][a-z0-9_-]*$/.test(s) && safeKey(s),
  'an app identifier'
)
const reference = str({ max: 192 }).refine(
  s => /^[a-zA-Z0-9:_-]+$/.test(s) && safeKey(s),
  'a record ID'
)
const values = record(str({ max: 8192 }), { max: 64 })
  .refine(fields => Object.keys(fields).every(k => identifier.parse(k).ok), 'named fields')
  .map(fields => Object.freeze(fields))
const version = int({ min: 1 })

const operation = tagged('op', {
  get: obj({ record: reference }),
  page: obj({
    query: identifier,
    params: values,
    cursor: str({ max: 2048 }).optional(),
    limit: int({ min: 1, max: 200 }).optional(),
  }),
  create: obj({ collection: identifier, values }),
  update: obj({ record: reference, version, values }),
  delete: obj({ record: reference, version }),
  signal: obj({ kind: identifier, values, record: reference.optional() }),
  run: obj({ action: identifier, args: values, record: reference.optional() }),
  grant: obj({ record: reference, who: reference, privilege: identifier }),
  revoke: obj({ record: reference, who: reference, privilege: identifier }),
  share: obj({ record: reference, privilege: identifier }),
})

type Call = Infer<typeof operation>
export type MemberRead = Extract<Call, { op: 'get' | 'page' }>
export type Change = Exclude<Call, MemberRead>
type QueryResult = { ok: true; data: Uint8Array } | { ok: false; refusal: Refusal }
type ChangeResult = { ok: true; undo?: (signal: AbortSignal) => Promise<boolean> } | { ok: false }

export interface MemberApp {
  readonly scope: ServiceScope
  readonly viewing: Pick<ReturnType<typeof createViewing>, 'canView' | 'useViewing'>
  readonly target: ViewingTarget
  readonly closed: AbortSignal
  readonly requires: { readonly id: string; readonly version: string }
  // Already bound to this member and installation. Reads use the same masked projection
  // as a member's own view. A prepared change commits only at the version it previewed.
  read(query: MemberRead, signal: AbortSignal): Promise<Uint8Array | null>
  prepare(change: Change, signal: AbortSignal): Promise<PreparedChange | null>
}

export interface PreparedChange {
  readonly posts: readonly { readonly channel: string; readonly text: string }[]
  readonly effects: readonly string[]
  commit(signal: AbortSignal): Promise<ChangeResult>
}

export interface AppQuestion extends HostChoice {
  readonly app: string
  readonly plugin: ServicePackage
  readonly egress: boolean
  readonly mayRequestEgress: boolean
  readonly change: Change | null
  readonly posts: PreparedChange['posts']
  readonly effects: PreparedChange['effects']
}

export interface SurfaceState {
  readonly status: 'reading' | 'writing' | 'closed'
  readonly busy: boolean
  readonly changes: number
  readonly canUndo: boolean
}

export interface SurfaceControls {
  readonly plugin: ServicePackage
  readonly app: string
  snapshot(): SurfaceState
  subscribe(listener: () => void): () => void
  allow(): void
  undo(): Promise<boolean>
  stop(): void
}

const denied = (): QueryResult => ({ ok: false, refusal: notFound() })
const needsClick = (): QueryResult => ({
  ok: false,
  refusal: offAccount('app_session', 'Allow this plugin to make changes as you first.'),
})
const needsConfirmation = (): QueryResult => ({
  ok: false,
  refusal: offAccount('app_session_confirm', 'Confirm this change in the app prompt.'),
})

function needsConsent(change: Change, prepared: PreparedChange): boolean {
  switch (change.op) {
    case 'create':
    case 'update':
    case 'signal':
      return prepared.effects.length > 0 || prepared.posts.length > 0
    case 'run':
    case 'grant':
    case 'revoke':
    case 'delete':
    case 'share':
      return true
  }
}

const fits = (plan: PreparedChange) =>
  plan.posts.length <= 20 &&
  plan.effects.length <= 100 &&
  plan.posts.every(post => post.channel.length <= 192 && post.text.length <= 8192) &&
  plan.effects.every(effect => effect.length > 0 && effect.length <= 256)

function readCall(bytes: Uint8Array) {
  const raw = readCanonical(bytes, jsonObject, 64 * 1024)
  if (!raw) return null
  const result = operation.parse(raw)
  if (!result.ok || Object.keys(raw).length !== Object.keys(result.value).length) return null
  return Object.freeze(result.value)
}

// The host retains controls. Only call() crosses the plugin's private channel.
// Neither the member, app ID, permission flags nor the destination come from a call.
export async function openPluginSurface(
  app: MemberApp,
  grants: PluginGrants,
  plugin: ServicePackage,
  present: (question: AppQuestion) => void
) {
  const target = Object.freeze({ ...app.target })
  if (
    !granted(grants) ||
    !grants.plugins.includes(plugin) ||
    grants.scope !== app.scope ||
    app.closed.aborted ||
    plugin.id !== app.requires.id ||
    !satisfiesVersion(plugin.version, app.requires.version) ||
    target.kind !== 'app' ||
    !app.viewing.canView(target)
  )
    return null

  const life = new AbortController()
  const { signal } = life
  const listeners = new Set<() => void>()
  let changes = 0
  let allowed = false
  let busy = false
  let lastUndo: ((s: AbortSignal) => Promise<boolean>) | undefined
  const snapshot = (): SurfaceState =>
    Object.freeze({
      status: signal.aborted ? 'closed' : allowed ? 'writing' : 'reading',
      busy,
      changes,
      canUndo: !!lastUndo && !busy && !signal.aborted,
    })
  let state = snapshot()
  const publish = () => {
    state = snapshot()
    for (const listener of listeners) listener()
  }

  const available = () =>
    !signal.aborted && !app.closed.aborted && granted(grants) && !!app.viewing.canView(target)
  const forget = app.viewing.useViewing.subscribe(() => {
    if (!available()) stop()
  })
  function stop() {
    if (signal.aborted) return
    grants.signal.removeEventListener('abort', stop)
    app.closed.removeEventListener('abort', stop)
    forget()
    lastUndo = undefined
    allowed = false
    busy = false
    life.abort()
    publish()
    listeners.clear()
  }
  app.closed.addEventListener('abort', stop, { once: true })
  grants.signal.addEventListener('abort', stop, { once: true })

  const confirm = (change: Change | null = null, plan?: PreparedChange) => {
    const hasExit = grants.plugins.some(p =>
      [...p.required, ...p.optional].some(perm => egress(perm) && grants.has(p, perm))
    )
    return askHost(
      present,
      {
        app: target.name,
        plugin,
        egress: hasExit,
        mayRequestEgress: !hasExit && grants.plugins.some(p => p.optional.some(egress)),
        change,
        posts: Object.freeze(plan?.posts.map(p => Object.freeze({ ...p })) ?? []),
        effects: Object.freeze([...(plan?.effects ?? [])]),
      },
      signal
    )
  }
  if (!(await confirm()) || !available()) {
    stop()
    return null
  }

  const controls: SurfaceControls = {
    plugin,
    app: target.name,
    snapshot: () => state,
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    allow() {
      if (!available()) return
      allowed = true
      publish()
    },
    async undo() {
      if (!allowed || !available() || busy || !lastUndo) return false
      busy = true
      const undo = lastUndo
      lastUndo = undefined
      publish()
      try {
        return available() && (await undo(signal)) && available()
      } catch {
        return false
      } finally {
        busy = false
        publish()
      }
    },
    stop,
  }

  const call = async (bytes: Uint8Array): Promise<QueryResult> => {
    if (!available()) return denied()
    const op = readCall(bytes)
    if (!op) return { ok: false, refusal: invalidLine('op', 'Choose a supported app operation.') }
    if (busy) return { ok: false, refusal: rate('app_session', 1, 'Wait for the current request.') }
    busy = true
    publish()
    try {
      if (!available()) return denied()
      if (op.op === 'get' || op.op === 'page') {
        const data = await app.read(op, signal)
        if (!available() || !data || data.length > 1024 * 1024) return denied()
        return { ok: true, data: new Uint8Array(data) }
      }
      if (!allowed) return needsClick()
      const plan = await app.prepare(op, signal)
      if (!plan || !available() || !fits(plan)) return denied()
      if (needsConsent(op, plan) && !(await confirm(op, plan))) return needsConfirmation()
      if (!available()) return denied()
      const result = await plan.commit(signal)
      if (!available() || !result.ok) return denied()
      if (op.op !== 'signal') {
        changes++
        lastUndo = result.undo
      }
      return { ok: true, data: new Uint8Array() }
    } catch {
      return denied()
    } finally {
      busy = false
      publish()
    }
  }
  return { controls: Object.freeze(controls), call }
}
