import type { Clock } from '../clock'
import { randomHex } from '../bytes'
import { conflict, invalidLine, Refused } from '../refusal'
import { isInspected, type ServicePackage } from './package'
import { lines, type PermLine } from './perm_text'
import { covers, needsMirror, permissionIssues } from './permissions'
import { summaryLine } from './summary'
import { satisfiesVersion } from './version'

export interface ServiceScope {
  readonly kind: 'hosted' | 'p2p'
  readonly ended: AbortSignal
}

export interface GrantItem {
  readonly plugin: ServicePackage
  readonly permissions: readonly PermLine[]
}

export interface GrantPrompt {
  readonly id: string
  readonly kind: 'connect' | 'request'
  readonly scope: ServiceScope['kind']
  readonly requestedBy: ServicePackage
  readonly peers: readonly ServicePackage[]
  readonly items: readonly GrantItem[]
  readonly combined: string | null
  readonly signal: AbortSignal
  accept(checked: readonly string[]): boolean
  cancel(): void
}

export interface GrantHost {
  readonly clock: Clock
  readonly scope: ServiceScope
  present(prompt: GrantPrompt): void
  // A native host must confirm the exact package and grants in its own process.
  readonly platform:
    | { kind: 'web' }
    | {
        kind: 'native'
        confirm(items: readonly GrantItem[], signal: AbortSignal): Promise<boolean>
      }
}

export const confirmationKey = (plugin: ServicePackage, perm: string) => plugin.id + '/' + perm

function dependencies(root: ServicePackage, packages: readonly ServicePackage[]) {
  if (packages.length >= 64 || ![root, ...packages].every(isInspected))
    throw new Refused(invalidLine('plugin', 'Choose inspected packages.'))
  const installed = new Map<string, ServicePackage>()
  for (const p of [root, ...packages]) {
    if (installed.has(p.id)) throw new Refused(conflict('Choose one version of each plugin.'))
    installed.set(p.id, p)
  }
  const order = new Set<ServicePackage>()
  const path = new Set<ServicePackage>()
  const visit = (item: ServicePackage) => {
    if (order.has(item)) return
    if (path.has(item)) throw new Refused(conflict('The plugin dependencies form a loop.'))
    path.add(item)
    for (const [name, range] of Object.entries(item.depends)) {
      const found = installed.get(name)
      if (!found || !satisfiesVersion(found.version, range))
        throw new Refused(conflict(`Choose a compatible version of ${name}.`))
      visit(found)
    }
    order.add(item)
    path.delete(item)
  }
  visit(root)
  return [...order]
}

type PromptFields = Pick<GrantPrompt, 'kind' | 'requestedBy' | 'items' | 'combined' | 'peers'>

function decision(host: GrantHost, fields: PromptFields, stop: AbortSignal): Promise<boolean> {
  const checks = new Set(
    fields.items.flatMap(item =>
      item.permissions.filter(p => p.risk === 'C').map(p => confirmationKey(item.plugin, p.perm))
    )
  )
  const life = new AbortController()
  return new Promise(resolve => {
    let settled = false
    const finish = (ok: boolean) => {
      if (settled) return
      settled = true
      stop.removeEventListener('abort', cancel)
      life.abort()
      resolve(ok && !stop.aborted)
    }
    const cancel = () => finish(false)
    if (stop.aborted) return cancel()
    stop.addEventListener('abort', cancel, { once: true })
    try {
      host.present(
        Object.freeze({
          ...fields,
          id: randomHex(16),
          scope: host.scope.kind,
          signal: life.signal,
          cancel,
          accept(checked: readonly string[]) {
            if (settled || stop.aborted || [...checks].some(key => !checked.includes(key)))
              return false
            finish(true)
            return true
          },
        })
      )
    } catch {
      cancel()
    }
  })
}

const promptItems = (grants: Map<ServicePackage, readonly string[]>) =>
  Object.freeze(
    [...grants].map(([plugin, perms]) =>
      Object.freeze({
        plugin,
        permissions: Object.freeze(lines(perms).map(item => Object.freeze(item))),
      })
    )
  )

const permissions = (grants: Map<ServicePackage, readonly string[]>) => [
  ...new Set([...grants.values()].flat()),
]

const active = new WeakSet<object>()

export interface PluginGrants {
  readonly plugins: readonly ServicePackage[]
  readonly signal: AbortSignal
  has(plugin: ServicePackage, perm: string): boolean
  gesture(plugin: ServicePackage, handler: string): { token: string; end(): void } | null
  request(plugin: ServicePackage, handler: string, token: string, perms: string[]): Promise<boolean>
  stop(): void
}

export const granted = (grants: PluginGrants) => active.has(grants) && !grants.signal.aborted

// One desk for one signed-in account or P2P identity. A change of profile, pause,
// disconnect or revocation ends the session and all its outstanding requests.
export function permissionDesk(host: GrantHost) {
  const refused = new Map<string, number>()
  const { clock, scope, platform } = host
  let occupied = false

  return async (
    root: ServicePackage,
    available: readonly ServicePackage[]
  ): Promise<PluginGrants | null> => {
    const plugins = Object.freeze(dependencies(root, available))
    if (occupied || scope.ended.aborted) return null
    occupied = true
    const life = new AbortController()
    const signal = life.signal
    const grants = new Map([root, ...plugins].map(p => [p, p.required] as const))
    const gestures = new Map<ServicePackage, { handler: string; token: string; at: number }>()
    let asking = false
    const stop = () => {
      if (signal.aborted) return
      scope.ended.removeEventListener('abort', stop)
      gestures.clear()
      grants.clear()
      life.abort()
      occupied = false
    }
    scope.ended.addEventListener('abort', stop, { once: true })

    const ask = async (requester: ServicePackage, extra?: string[]) => {
      const after = new Map(grants)
      if (extra) after.set(requester, [...(grants.get(requester) ?? []), ...extra])
      const all = permissions(after)
      const items = promptItems(extra ? new Map([[requester, extra]]) : after)
      if (
        !(await decision(
          host,
          {
            kind: extra ? 'request' : 'connect',
            requestedBy: requester,
            peers: plugins,
            combined: summaryLine(all),
            items,
          },
          signal
        )) ||
        signal.aborted
      )
        return false
      if (platform.kind === 'native' && needsMirror(all)) {
        try {
          if (!(await platform.confirm(promptItems(after), signal))) return false
        } catch {
          return false
        }
      }
      return !signal.aborted
    }

    if (!(await ask(root)) || signal.aborted) {
      stop()
      return null
    }
    const session: PluginGrants = {
      plugins,
      signal,
      stop,
      has(plugin, perm) {
        return !signal.aborted && covers(grants.get(plugin) ?? [], perm)
      },
      gesture(plugin, handler) {
        if (signal.aborted || !grants.has(plugin) || !handler || handler.length > 64) return null
        const token = randomHex(16)
        gestures.set(plugin, { handler, token, at: clock.elapsed() })
        return {
          token,
          end() {
            if (gestures.get(plugin)?.token === token) gestures.delete(plugin)
          },
        }
      },
      async request(plugin, handler, token, perms) {
        const action = gestures.get(plugin)
        if (!action || action.handler !== handler || action.token !== token) return false
        gestures.delete(plugin)
        if (asking || signal.aborted || clock.elapsed() - action.at >= 5000) return false
        const own = grants.get(plugin)
        if (!own || !perms.length || perms.length > plugin.optional.length) return false
        if (perms.some(p => !plugin.optional.includes(p))) return false
        const extra = [...new Set(perms)].filter(p => !covers(own, p))
        if (!extra.length) return true
        // Each name already passed the manifest's suffix check. Check dependencies
        // again now that only a subset of the optional permissions is being taken.
        const required = [...own, ...extra]
        if (permissionIssues({ required, optional: [] }, () => false).length) return false
        const keys = extra.map(p => plugin.id + '/' + p)
        if (keys.some(k => (refused.get(k) ?? 0) > clock.elapsed())) return false
        asking = true
        try {
          if (!(await ask(plugin, extra)) || signal.aborted) {
            if (!signal.aborted)
              for (const key of keys) refused.set(key, clock.elapsed() + 86_400_000)
            return false
          }
          grants.set(plugin, required)
          return true
        } finally {
          asking = false
        }
      },
    }
    active.add(session)
    return Object.freeze(session)
  }
}
