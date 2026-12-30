// Every action the menus, sheets and the palette show. This module loads without the store
// (ctx.ts binds it), so a page without the app can still define actions.

import { notAName, type Label } from '../names'
import { begin } from '../command_log/capture'
import type { Action, ActionCtx, Args, Feedback, Scope } from './types'
import { cause, label, logError } from '../log'

const identities = new WeakMap<Action, (identity: NonNullable<ActionCtx['identity']>) => Action>()
export const bindIdentityAction = (
  action: Action,
  resolve: (identity: NonNullable<ActionCtx['identity']>) => Action
) => identities.set(action, resolve)
export const onIdentity = (action: Action, ctx: ActionCtx) =>
  ctx.identity ? (identities.get(action)?.(ctx.identity) ?? action) : action

interface Host {
  refresh(ctx: ActionCtx): ActionCtx | null
  gone(ctx: ActionCtx): void
  show?(ctx: ActionCtx, feedback: Feedback): () => void
}

let host: Host = { refresh: ctx => ctx, gone: () => {} }

export const bindActionHost = (next: Host) => {
  host = next
}

const ID = /^[\w-]+(?:\.[\w-]+)*$/
const ID_MAX = 200

// Ids without a namespace are the built-ins, `core.<id>`; only they register bare.
export const qualifiedId = (id: string) =>
  id.includes('.') && !id.startsWith('command_log.') ? id : `core.${id}`

// One object per registration, so an unregister only removes its own.
const entries = new Map<string, { action: Action }>()
const failed = new Set<string>()
const listeners = new Set<() => void>()
let listed: readonly Action[] | null = null
let version = 0

const changed = () => {
  listed = null
  version += 1
  for (const cb of [...listeners])
    try {
      cb()
    } catch (e) {
      logError('action listener', cause(e))
    }
}

export const subscribeActions = (cb: () => void) => {
  listeners.add(cb)
  return () => void listeners.delete(cb)
}

export const actionsVersion = () => version

export const defineAction = <A extends Args = Args>(a: Action<A>): (() => void) => {
  const action = a as unknown as Action
  if (
    typeof a.id !== 'string' ||
    a.id.length > ID_MAX ||
    !ID.test(a.id) ||
    a.id.startsWith('core.')
  ) {
    logError('bad action id', label(a.id))
    return () => {}
  }
  const key = qualifiedId(a.id)
  if (entries.has(key)) {
    logError('duplicate action', label(a.id))
    return () => {}
  }
  const entry = { action }
  entries.set(key, entry)
  changed()
  return () => {
    if (entries.get(key) !== entry) return
    entries.delete(key)
    failed.delete(key)
    changed()
  }
}

// Test files share one registry. One that needs it empty takes every action out with this and
// puts them back with the function it returns. The app never calls it.
export const isolateActions = (): (() => void) => {
  const put = (next: Map<string, { action: Action }>) => {
    entries.clear()
    failed.clear()
    for (const [key, entry] of next) entries.set(key, entry)
    changed()
  }
  const kept = new Map(entries)
  put(new Map())
  return () => put(kept)
}

export const actionById = (id: string, ctx?: ActionCtx): Action | undefined => {
  const action = entries.get(qualifiedId(id))?.action
  if (!action || action.egg) return undefined
  const resolved = ctx ? onIdentity(action, ctx) : action
  return resolved.egg ? undefined : resolved
}

export const allActions = (): readonly Action[] =>
  (listed ??= [...entries.values()].map(e => e.action).filter(a => !a.egg))

// An id alone cannot run an egg, including through a saved shortcut or stale palette
// result. Its owner must still hold this exact registration.
export const ownsEgg = (action: Action) =>
  action.egg === true && entries.get(qualifiedId(action.id))?.action === action

// Runs one of the action's own functions; when it throws, the action shows as `fallback` and
// the error is logged once.
export const guardAction = <T>(a: Action, f: () => T, fallback: T): T => {
  try {
    return f()
  } catch (e) {
    const key = qualifiedId(a.id)
    if (!failed.has(key)) {
      failed.add(key)
      logError('action', label(a.id), cause(e))
    }
    return fallback
  }
}

export const isAvailable = (a: Action, ctx: ActionCtx) => {
  // Private rows are only available to their own built-in menu actions.
  if (
    (ctx.target.kind === 'private_reply' || ctx.target.kind === 'mail_rows') &&
    (ctx.via !== 'menu' || a.id.includes('.') || !a.targets?.includes(ctx.target.kind))
  )
    return false
  return (
    !a.egg && guardAction(a, () => (a.scope !== 'p2p' || !!ctx.identity) && a.available(ctx), false)
  )
}

const orderOf = (a: Action, ctx: ActionCtx) =>
  a.orderFor ? guardAction(a, () => a.orderFor!(ctx), a.order ?? 500) : (a.order ?? 500)

const byOrder = (list: Action[], ctx: ActionCtx) => {
  const at = new Map(list.map(a => [a, orderOf(a, ctx)]))
  return list.sort((a, b) => at.get(a)! - at.get(b)!)
}

export const actionsFor = (ctx: ActionCtx, scopes?: Scope | readonly Scope[]): Action[] => {
  const want = scopes === undefined ? null : typeof scopes === 'string' ? [scopes] : scopes
  return byOrder(
    allActions()
      .map(a => onIdentity(a, ctx))
      .filter(a => (!want || want.includes(a.scope)) && isAvailable(a, ctx)),
    ctx
  )
}

export const targetActions = (ctx: ActionCtx): Action[] =>
  byOrder(
    allActions()
      .map(a => onIdentity(a, ctx))
      .filter(a => a.targets?.includes(ctx.target.kind) && isAvailable(a, ctx)),
    ctx
  )

export const labelOf = (a: Action, ctx: ActionCtx): Label =>
  a.label ? guardAction(a, () => a.label!(ctx), notAName(a.title)) : notAName(a.title)

// The action and its context on fresh state, or null (said once) when it is no longer there.
export const recheckAction = (
  id: string,
  ctx: ActionCtx
): { action: Action; ctx: ActionCtx } | null => {
  const action = actionById(id, ctx)
  const fresh = action ? host.refresh(ctx) : null
  if (action && fresh && isAvailable(action, fresh)) {
    const line = action.unavailable?.(fresh)
    if (!line) return { action, ctx: fresh }
    host.show?.(fresh, { kind: 'error', text: line })
    return null
  }
  host.gone(ctx)
  return null
}

// Says that what an action was opened on is gone.
export const noLongerAvailable = (ctx: ActionCtx) => host.gone(ctx)

export const cancelledAction = (action: Action, ctx: ActionCtx, args: Args) =>
  begin(ctx.acct, () => ({ kind: 'action', action, ctx, args }))?.('cancelled')

// Observe the run on the same account from start to finish. Legacy actions that
// already handle their own result keep their boolean return and existing UI.
export const runAction = async (
  id: string,
  original: ActionCtx,
  args: Args = {},
  menu = false
): Promise<boolean | Feedback> => {
  const hit = recheckAction(id, original)
  if (!hit) return false
  const { action, ctx } = hit
  const finish = begin(ctx.acct, () => ({ kind: 'action', action, ctx, args }))
  const controller = new AbortController()
  const abort = () => controller.abort()
  const session = ctx.acct.lifetime.sessionMark()
  session.addEventListener('abort', abort, { once: true })
  let dismiss: (() => void) | undefined
  const timer = ctx.acct.time.after(300, () => {
    if (!controller.signal.aborted)
      dismiss = host.show?.(ctx, { kind: 'info', text: 'Working', cancel: abort })
  })
  let feedback: Feedback | void
  try {
    const active = { ...ctx, signal: controller.signal }
    const work = menu && action.menuRun ? action.menuRun(active) : action.run(active, args)
    // An older action might ignore its signal. Release the result row immediately
    // and discard any eventual completion from that run.
    const cancelled = new Promise<void>(resolve => {
      if (controller.signal.aborted) resolve()
      else controller.signal.addEventListener('abort', () => resolve(), { once: true })
    })
    feedback = await Promise.race([work, cancelled])
  } catch (error) {
    feedback = {
      kind: 'error',
      text: error instanceof Error ? error.message : 'Could not run command',
    }
  } finally {
    timer()
    dismiss?.()
    session.removeEventListener('abort', abort)
  }
  if (controller.signal.aborted) {
    finish?.('cancelled')
    if (!session.aborted) host.show?.(ctx, { kind: 'info', text: 'Cancelled' })
    return false
  }
  if (!feedback) {
    finish?.('ok')
    return true
  }
  // Give the log and the result row a single shared, time-limited undo.
  const result = { ...feedback }
  if (feedback.open) {
    const open = feedback.open
    result.open = {
      label: open.label,
      run: () => {
        if (!session.aborted) open.run()
      },
    }
  }
  if (feedback.undo) {
    const until = ctx.acct.time.now() + 10_000
    const undo = feedback.undo
    let used = false
    result.undo = async () => {
      if (used || session.aborted || ctx.acct.time.now() >= until) throw new Error('Undo expired')
      used = true
      await undo()
    }
  }
  finish?.(result.kind, result)
  host.show?.(ctx, result)
  return result
}
