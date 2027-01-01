// A signed-in account synchronizes its hosted settings with its site. Local-only settings
// stay attached to their browser and peer identity, including during a conflict or handoff.
import { ops } from './api/gen'
import { statusOf } from './api_errors'
import { jsonObject, jsonOr } from './schema'
import { operation, sendTo } from './asks'
import type { AccountSession } from './client/session'
import {
  EMPTY_NOTIFY,
  hostedThreadFollows,
  notifySetting,
  parseNotify,
  type NotifyPrefs,
  type Rule,
  type PushKind,
  type QuietHours,
} from './notify'
import { readLocal, writeLocal } from './settings'

type SyncedRule = Omit<Rule, 'level'> & { level?: Exclude<Rule['level'], 'new_posts'> }
type Rules = Record<string, SyncedRule>

// New posts is local. The push service accepts the ordinary mention level.
function synced(rules: Record<string, Rule>): Rules {
  const out: Rules = Object.create(null)
  for (const [id, { level, ...rule }] of Object.entries(rules)) {
    out[id] = level ? { ...rule, level: level === 'new_posts' ? 'mentions' : level } : rule
  }
  return out
}
export interface HostedRules {
  v: 1
  servers: Rules
  channels: Rules
  dms: Rules
  threads: Record<string, boolean>
  kinds: Record<PushKind, boolean>
  quiet_hours: QuietHours | null
}

export function hostedRules(p: NotifyPrefs): HostedRules {
  return {
    v: 1,
    servers: synced(p.servers),
    channels: synced(p.channels),
    dms: synced(p.dms),
    threads: hostedThreadFollows(p.threads) ?? {},
    kinds: {
      dms: p.kinds?.dms !== false,
      mentions: p.kinds?.mentions !== false,
      replies: p.kinds?.replies !== false,
      calls: p.kinds?.calls !== false,
      friend_requests: p.kinds?.friend_requests !== false,
      p2p_wakes: p.kinds?.p2p_wakes !== false,
    },
    quiet_hours: p.quietHours ?? null,
  }
}

function decode(doc: unknown, now: number): HostedRules {
  const fields = doc && typeof doc === 'object' ? (doc as Record<string, unknown>) : {}
  return hostedRules(
    parseNotify(JSON.stringify({ ...fields, quietHours: fields.quiet_hours }), now)
  )
}

export function applyHosted(p: NotifyPrefs, rule: HostedRules, now: number): NotifyPrefs {
  const peers = Object.fromEntries(
    Object.entries(p.threads ?? {}).filter(([key]) => !/^t\d+$/.test(key))
  )
  return parseNotify(
    JSON.stringify({
      ...p,
      ...rule,
      channels: Object.fromEntries(
        Object.entries(rule.channels).map(([id, value]) => [
          id,
          value.level === 'mentions' && p.channels[id]?.level === 'new_posts'
            ? { ...value, level: 'new_posts' }
            : value,
        ])
      ),
      threads: { ...peers, ...rule.threads },
      quietHours: rule.quiet_hours,
    }),
    now
  )
}

function same(a: unknown, b: unknown): boolean {
  if (a === b) return true
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false
  const left = a as Record<string, unknown>,
    right = b as Record<string, unknown>
  const keys = Object.keys(left)
  return (
    keys.length === Object.keys(right).length &&
    keys.every(k => Object.hasOwn(right, k) && same(left[k], right[k]))
  )
}

// Apply only changes made since our last agreed baseline. Independent edits to two fields
// of the same server rule can be made by different devices.
function changed<T extends object>(base: T, local: T, remote: T): T {
  const result = { ...remote }
  for (const k of new Set([...Object.keys(base), ...Object.keys(local)]) as Set<keyof T>) {
    if (same(base[k], local[k])) continue
    if (Object.hasOwn(local, k)) result[k] = local[k]
    else delete result[k]
  }
  return result
}

export function reconcileRules(
  base: HostedRules,
  local: HostedRules,
  remote: HostedRules
): HostedRules {
  const table = (old: Rules, wanted: Rules, other: Rules) => {
    const rules = { ...other }
    for (const key of new Set([...Object.keys(old), ...Object.keys(wanted)])) {
      if (same(old[key], wanted[key])) continue
      const merged = changed(old[key] ?? {}, wanted[key] ?? {}, other[key] ?? {})
      if (Object.keys(merged).length) rules[key] = merged
      else delete rules[key]
    }
    return rules
  }
  return {
    v: 1,
    servers: table(base.servers, local.servers, remote.servers),
    channels: table(base.channels, local.channels, remote.channels),
    dms: table(base.dms, local.dms, remote.dms),
    threads: changed(base.threads, local.threads, remote.threads),
    kinds: changed(base.kinds, local.kinds, remote.kinds),
    quiet_hours: same(base.quiet_hours, local.quiet_hours) ? remote.quiet_hours : local.quiet_hours,
  }
}

export function accountPushRules(acct: AccountSession): () => void {
  let token = acct.store.getState().token
  let owner: string | null = null
  let scope = ''
  let baseline = hostedRules(EMPTY_NOTIFY)
  let controller: AbortController | null = null
  let cancel: (() => void) | undefined
  const eligible = () => {
    const s = acct.store.getState()
    return s.token && s.instance?.features?.web_push && !s.guest ? (s.me?.username ?? null) : null
  }
  const later = (ms: number) => {
    cancel?.()
    cancel = acct.time.after(ms, () => {
      cancel = undefined
      void sync()
    })
  }
  async function sync() {
    if (!owner || controller) return
    const active = new AbortController()
    controller = active
    let delay = 300_000
    try {
      const { signal } = active
      for (let i = 0; i < 3; i++) {
        const remote = await sendTo(acct, operation(ops.push_rules, { signal }))
        if (signal.aborted) return
        const now = acct.time.now()
        const shared = decode(remote.rules, now)
        const snapshot = hostedRules(acct.store.getState().notifyPrefs)
        const wanted = reconcileRules(baseline, snapshot, shared)
        if (!same(wanted, shared)) {
          try {
            await sendTo(
              acct,
              operation(ops.update_push_rules, {
                body: { revision: remote.revision, rules: wanted },
                signal,
              })
            )
          } catch (e) {
            if (statusOf(e) === 409) {
              delay = 1500
              continue
            }
            throw e
          }
          if (signal.aborted) return
        }
        const p = acct.store.getState().notifyPrefs
        const current = hostedRules(p)
        const surviving = reconcileRules(snapshot, current, wanted)
        baseline = wanted
        writeLocal(scope, JSON.stringify(wanted))
        if (!same(current, surviving)) {
          const next = applyHosted(p, surviving, now)
          notifySetting.write(acct.conn, next, owner)
          acct.store.setState({ notifyPrefs: next })
          acct.store.getState().pruneNotify()
        }
        delay = same(wanted, surviving) ? 300_000 : 100
        break
      }
    } catch (e) {
      if (!active.signal.aborted) delay = statusOf(e) === 429 ? 60_000 : 30_000
    } finally {
      if (controller === active) {
        controller = null
        later(delay)
      }
    }
  }
  const update = () => {
    const next = eligible(),
      s = acct.store.getState()
    const key = next ? acct.conn.scoped('rchat_push_rules_base:' + next) : ''
    if (owner !== next || scope !== key || token !== s.token) {
      controller?.abort()
      controller = null
      cancel?.()
      owner = next
      scope = key
      token = s.token
      const raw = key ? readLocal(key) : null
      baseline = decode(jsonOr(raw, jsonObject, null), acct.time.now())
      if (owner) later(0)
      return
    }
    if (owner && !controller) later(140)
  }
  update()
  const off = acct.store.subscribe((s, p) => {
    if (
      s.token !== p.token ||
      s.me?.username !== p.me?.username ||
      s.instance !== p.instance ||
      s.guest !== p.guest ||
      s.notifyPrefs !== p.notifyPrefs
    )
      update()
  })
  return () => {
    off()
    cancel?.()
    controller?.abort()
    controller = null
  }
}
