import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { keyHintOf } from '../key_hints'
import { notAName } from '../names'
import type { ArgSpec, PaletteCommand } from '../palette'
import { sameSecret } from '../secret'
import { refreshCtx } from './ctx'
import {
  actionById,
  allActions,
  cancelledAction,
  guardAction,
  isAvailable,
  labelOf,
  noLongerAvailable,
  onIdentity,
} from './registry'
import {
  askable,
  confirmThenRun,
  dangerOf,
  expansionsOf,
  iconOf,
  runExpansion,
  valueSteps,
  type ValueStep,
} from './steps'
import type { Action, ActionCtx } from './types'

// Alternate names for destinations. These decorate registered rows only, so
// searches never create a shortcut around the action's own visibility rules.
const aliases = new Map<string, string[]>([
  ['switch_account', ['switch instance', 'switch identity', 'change account']],
  ['manage_accounts', ['manage instances', 'manage identities']],
  ['my_profile', ['profile']],
  ['settings_settings', ['preferences']],
  ['settings_general', ['keyboard shortcuts', 'key bindings']],
  ['settings_palette', ['palette settings', 'command search']],
  ['settings_social', ['feed settings']],
  ['settings_profile', ['edit profile']],
  ['settings_notifications', ['notification settings', 'alerts settings']],
  ['command_log.open', ['command history', 'action history']],
])

// The actor may already differ from the displayed account when a command
// opens. Never let a later switch move a pending pick across sessions.
export function currentPaletteActor(acct: AccountSession, s = acct.store.getState()) {
  const origin = acct.conn.origin
  const shown = client.shownVersion()
  const mark = acct.lifetime.sessionMark()
  return () => {
    const { open, actor } = client.palette.store.getState()
    const now = acct.store.getState()
    return (
      (!open || !actor || actor === acct) &&
      client.shownVersion() === shown &&
      acct.conn.origin === origin &&
      acct.lifetime.sessionMark() === mark &&
      now.me?.username === s.me?.username &&
      now.guest === s.guest &&
      now.signedOut === s.signedOut &&
      now.authExpired === s.authExpired &&
      now.streamer === s.streamer &&
      sameSecret(now.token, s.token)
    )
  }
}

// Capture once for the whole list, including a command's argument steps.
// A row opened for one place must never act on the next place just because
// the new place also supports that command.
function scopeOf(ctx: ActionCtx) {
  const { acct, s, identity } = ctx
  const active = currentPaletteActor(acct, s)
  const peer = identity?.useP2p.getState()
  return (a: Action) => {
    if (!active()) return null
    const fresh = refreshCtx(ctx)
    if (!fresh || actionById(a.id, fresh) !== a) return null
    const current = identity?.useP2p.getState()
    if (peer?.ik !== current?.ik || peer?.account !== current?.account) return null
    if (ctx.target.kind === 'none') {
      if ((acct.identities.viewed() ?? null) !== (identity ?? null)) return null
      if (
        (a.scope !== 'global' || a.command) &&
        (fresh.server !== ctx.server ||
          fresh.list !== ctx.list ||
          fresh.member?.username !== ctx.member?.username ||
          current?.home !== peer?.home ||
          current?.chat?.room !== peer?.chat?.room ||
          current?.chat?.ch !== peer?.chat?.ch ||
          current?.thread?.root !== peer?.thread?.root ||
          current?.server?.room !== peer?.server?.room ||
          current?.server?.ch !== peer?.server?.ch)
      )
        return null
    }
    if (a.group === 'selection' && s.selection !== fresh.s.selection) return null
    return fresh
  }
}

const enabled = (a: Action, ctx: ActionCtx) =>
  isAvailable(a, ctx) && guardAction(a, () => !a.unavailable?.(ctx), false)

const argOf = (a: Action, step: ValueStep, ctx: ActionCtx): ArgSpec => {
  if (step.kind === 'choice')
    return {
      placeholder: step.prompt,
      choices: [
        ...(step.optional ? [{ value: '', label: notAName('Skip') }] : []),
        ...step
          .choices(ctx, '')
          .filter(c => !c.disabled)
          .map(({ value, label, subtitle }) => ({ value, label, subtitle })),
      ],
    }
  const check = step.check
  return {
    placeholder: step.prompt,
    check: check && (text => guardAction(a, () => check(text, ctx), 'Invalid value')),
  }
}

export const paletteRow = (a: Action, ctx: ActionCtx, current = scopeOf(ctx)): PaletteCommand => {
  const title = labelOf(a, ctx)
  const unavailable = a.unavailable?.(ctx)
  const steps = valueSteps(a)
  const fields = steps.map(st => argOf(a, st, ctx))
  const valuesOf = (values: string[]) =>
    Object.fromEntries(steps.slice(0, values.length).map((st, i) => [st.name, values[i]]))
  const step = steps[0]
  const parse = a.parse
  return {
    id: a.id,
    action: a.id,
    title,
    subtitle: unavailable ?? a.subtitle?.(ctx),
    disabled: !!unavailable,
    group: a.group ?? 'commands',
    icon: iconOf(a, ctx),
    aliases: aliases.get(a.id),
    keywords: title === a.title ? a.keywords : [...(a.keywords ?? []), a.title],
    danger: dangerOf(a, ctx),
    name: a.name,
    hint: keyHintOf(a.id),
    keepOpen: a.keepOpen,
    slash: a.slash,
    parse: step && parse && (text => guardAction(a, () => parse(text), null)),
    arg: fields[0],
    steps: fields,
    cancel: values => {
      if (current(a)) cancelledAction(a, ctx, valuesOf(values))
    },
    available: () => {
      const fresh = current(a)
      return (
        !unavailable &&
        !!fresh &&
        enabled(a, fresh) &&
        guardAction(a, () => askable(a, fresh), false)
      )
    },
    run: (arg, rest = []) => {
      if (unavailable) return
      const fresh = current(a)
      if (!fresh) return noLongerAvailable(ctx)
      const values = arg === undefined ? [] : [arg, ...rest]
      const valid = guardAction(
        a,
        () =>
          steps.every((step, i) => {
            const value = values[i]
            if (value === undefined) return false
            if (step.kind === 'text') return !step.check?.(value, fresh)
            return (
              (step.optional && value === '') ||
              step.choices(fresh, '').some(c => !c.disabled && c.value === value)
            )
          }),
        false
      )
      if (!valid) return noLongerAvailable(ctx)
      return confirmThenRun(a, fresh, valuesOf(values))
    },
  }
}

const expansionRows = (
  a: Action,
  ctx: ActionCtx,
  current: ReturnType<typeof scopeOf>
): PaletteCommand[] =>
  expansionsOf(a, ctx).map(x => ({
    id: `${a.id}_${x.key}`,
    action: a.id,
    title: x.label,
    subtitle: x.subtitle,
    subtitleName: x.subtitleName,
    group: a.group ?? 'commands',
    icon: x.icon ?? iconOf(a, ctx),
    keywords: a.keywords,
    danger: x.danger ?? a.danger,
    name: x.name,
    keepOpen: a.keepOpen,
    available: () => {
      const fresh = current(a)
      return (
        !!fresh && enabled(a, fresh) && expansionsOf(a, fresh).some(entry => entry.key === x.key)
      )
    },
    run: () => {
      const fresh = current(a)
      return fresh ? runExpansion(a, fresh, x.key) : noLongerAvailable(ctx)
    },
  }))

const rowsOf = (
  a: Action,
  ctx: ActionCtx,
  current: ReturnType<typeof scopeOf>
): PaletteCommand[] =>
  a.expand ? expansionRows(a, ctx, current) : askable(a, ctx) ? [paletteRow(a, ctx, current)] : []

// In registration order; a row id that is already taken keeps its first row.
export const paletteCommands = (ctx: ActionCtx): PaletteCommand[] => {
  const seen = new Set<string>()
  const current = scopeOf(ctx)
  return allActions()
    .map(a => onIdentity(a, ctx))
    .flatMap(a => (isAvailable(a, ctx) ? guardAction(a, () => rowsOf(a, ctx, current), []) : []))
    .filter(r => {
      if (seen.has(r.id)) return false
      seen.add(r.id)
      return true
    })
}
