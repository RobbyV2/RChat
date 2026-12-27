import { isRecord } from '../bytes'
import type { Time } from '../clock'
import { readArchive } from '../packages/archive'
import { canonicalData, readCanonical, safeKey } from '../packages/value'
import { matchesAppRequirement } from '../packages/version'
import { permissionDesk, type GrantPrompt } from '../plugins/grants'
import { activatePlugin, type ActivePlugin, type PluginWorkerFactory } from '../plugins/host'
import { inspectServices, pluginPackageLimits } from '../plugins/package'
import { covers } from '../plugins/permissions'
import type { InstalledPlugin } from '../plugins/store'
import {
  installPluginPackage,
  installedPlugin,
  pluginArchive,
  PLUGIN_STORE_KEY,
  type PluginRegistryOptions,
} from '../plugins/registry'
import { checkView } from '../plugins/view_check'
import { jsonObject } from '../schema'
import type { InstalledApp } from './installed'
import { workspaceOperations, type WorkspaceRecords } from './required_plugin_member'
import { openPluginSurface, type AppQuestion, type MemberApp } from './surface_session'

export type RequiredPluginManifest = NonNullable<
  NonNullable<InstalledApp['definition']['requires']>['plugin']
>

export function pluginServices(app: InstalledApp) {
  const pages = app.definition.pages.filter(page => page.view.c === 'plugin')
  return pages.length
    ? [
        ...new Set(
          pages.map(page => page.view.surface).filter((s): s is string => typeof s === 'string')
        ),
      ]
    : ['app']
}

export type PluginView =
  | { type: 'text'; text: string }
  | { type: 'button'; label: string; on: string; disabled?: boolean }
  | { type: 'stack' | 'row'; children: PluginView[] }

// checkView enforces depth, node and text budgets. Keep the rendered subset
// data-only: no remote assets, markup, links, CSS or arbitrary DOM.
function supported(node: unknown): node is PluginView {
  if (!isRecord(node)) return false
  switch (node.type) {
    case 'text':
    case 'button':
      return true
    case 'stack':
    case 'row':
      return Array.isArray(node.children) && node.children.every(supported)
    default:
      return false
  }
}

interface Connection
  extends PluginRegistryOptions, Pick<MemberApp, 'target' | 'viewing' | 'closed'> {
  app: InstalledApp
  service: string
  records: WorkspaceRecords
  clock: Time
  allowed(): boolean
  currentApp(signal: AbortSignal): Promise<boolean>
  signals(): boolean
  permissions(prompt: GrantPrompt): void
  consent(prompt: AppQuestion): void
  workerFactory?: PluginWorkerFactory
}

const capability = 'ui:slots'

function availability(requirement: RequiredPluginManifest, record: InstalledPlugin | null) {
  if (!record) return 'missing'
  if (!record.enabled) return 'disabled'
  if (!matchesAppRequirement(record.version, requirement.version)) return 'incompatible'
  if (!record.grants.includes(capability)) return 'ungranted'
  return 'installed'
}

export function requiredPluginState(
  requirement: RequiredPluginManifest,
  registry: Pick<PluginRegistryOptions, 'device' | 'key'>
) {
  return availability(requirement, installedPlugin(requirement.id, registry))
}

export class PluginFileNeeded extends Error {
  constructor() {
    super('Choose the original installed package to verify its contents on this device.')
  }
}

const unavailable = () => new Error('This plugin cannot open the requested app surface.')

// Local package selection is explicit. A repo string in an app is only an
// attribution hint. It can never supply code, grant a permission or select
// another installation when the requested one is disabled.
export async function connectRequiredPlugin(host: Connection, file?: Blob) {
  const { app, service, closed } = host
  const requirement = app.definition.requires?.plugin
  if (!requirement || !pluginServices(app).includes(service)) throw unavailable()
  let record = installedPlugin(requirement.id, host)
  const state = availability(requirement, record)
  if (
    closed.aborted ||
    !host.allowed() ||
    app.state !== 'on' ||
    !safeKey(requirement.id) ||
    !/^[a-z][a-z0-9-]{1,39}$/.test(requirement.id) ||
    !host.viewing.canView(host.target) ||
    host.target.kind !== 'app' ||
    !safeKey(service) ||
    !/^[a-z][a-z0-9_.-]{0,63}$/.test(service) ||
    (state !== 'installed' && !(state === 'missing' && file))
  )
    throw unavailable()
  const life = new AbortController()
  const scope = { kind: 'hosted', ended: life.signal } as const
  const live = () =>
    !life.signal.aborted &&
    !closed.aborted &&
    host.allowed() &&
    !!host.viewing.canView(host.target) &&
    JSON.stringify(installedPlugin(requirement.id, host)) === JSON.stringify(record)
  function check() {
    if (live()) return true
    stop()
    return false
  }
  async function currentApp() {
    if (check() && (await host.currentApp(life.signal).catch(() => false)) && check()) return true
    stop()
    return false
  }
  let worker: ActivePlugin | undefined
  const off = host.device.watch?.(host.key ?? PLUGIN_STORE_KEY, () => check())
  const poll = host.clock.every(1000, () => check())
  function stop() {
    if (life.signal.aborted) return
    life.abort()
    closed.removeEventListener('abort', stop)
    off?.()
    poll()
    worker?.close()
  }
  closed.addEventListener('abort', stop, { once: true })
  try {
    if (file && file.size > pluginPackageLimits.packed) throw unavailable()
    const bytes = file
      ? new Uint8Array(await file.arrayBuffer())
      : record && (await pluginArchive(record, host))
    if (!bytes) throw new PluginFileNeeded()
    if (!check()) throw unavailable()
    const inspection = {
      ...host.inspection,
      ...(record && { expectedHash: record.hash }),
    }
    const plugin = await inspectServices(bytes, inspection)
    const verified = (entry: InstalledPlugin) =>
      entry.id === plugin.id &&
      entry.hash === plugin.hash &&
      entry.version === plugin.version &&
      availability(requirement, entry) === 'installed' &&
      plugin.required.every(p => covers(entry.grants, p))
    if (
      !check() ||
      plugin.id !== requirement.id ||
      !matchesAppRequirement(plugin.version, requirement.version) ||
      !plugin.services.includes(service) ||
      !plugin.required.includes(capability) ||
      Object.keys(plugin.depends).length ||
      (record && !verified(record))
    )
      throw unavailable()
    // This bridge accepts isolated JavaScript workers only. Rust activation
    // remains behind the developer host and its own toolchain checks.
    if ((await readArchive(bytes, pluginPackageLimits)).has('plugin.wasm') || !check())
      throw unavailable()
    const grants = await permissionDesk({
      scope,
      clock: host.clock,
      platform: { kind: 'web' },
      present: host.permissions,
    })(plugin, [])
    if (!grants?.has(plugin, capability) || !check()) throw unavailable()
    const surface = await openPluginSurface(
      {
        ...workspaceOperations(
          app,
          host.records,
          currentApp,
          () => host.signals() && grants.has(plugin, 'signals')
        ),
        scope,
        closed: life.signal,
        target: host.target,
        viewing: host.viewing,
        requires: requirement,
      },
      grants,
      plugin,
      host.consent
    )
    if (!surface || !(await currentApp())) throw unavailable()
    const { controls, call } = surface
    controls.subscribe(() => {
      if (controls.snapshot().status === 'closed') stop()
    })
    if (file) {
      const installed = await installPluginPackage(bytes, {
        device: host.device,
        key: host.key,
        archives: host.archives,
        now: host.now,
        inspection: { ...inspection, expectedHash: plugin.hash },
        current: live,
      })
      record = installed.record
    }
    if (!record || !verified(record) || !check()) throw unavailable()
    worker = await activatePlugin(bytes, plugin, host.workerFactory, check)
    if (!check()) {
      worker.close()
      throw unavailable()
    }
    const active = worker
    let pending = false
    // Worker replies either draw a checked view or ask the host for one
    // scoped member operation. No handles or account credentials cross the port.
    async function invoke(input: unknown): Promise<PluginView> {
      if (pending || !check()) throw unavailable()
      pending = true
      try {
        for (let step = 0; step < 8; step++) {
          if (!check()) throw unavailable()
          const reply = await active.runtime.call('service.invoke', { service, input })
          if (!check() || !isRecord(reply) || Object.keys(reply).length !== 1) throw unavailable()
          if ('view' in reply && !checkView(reply.view).length && supported(reply.view))
            return reply.view
          if (!('request' in reply)) throw unavailable()
          const result = await call(canonicalData(reply.request))
          const data =
            result.ok && result.data.length
              ? readCanonical(result.data, jsonObject, 1024 * 1024)
              : null
          input = { event: 'response', result: result.ok ? { ok: true, data } : result }
        }
        throw unavailable()
      } catch (error) {
        stop()
        throw error
      } finally {
        pending = false
      }
    }
    const view = await invoke({ event: 'open' })
    return {
      controls,
      view,
      stop,
      action: (handler: string) => invoke({ event: 'action', handler }),
    }
  } catch (error) {
    stop()
    throw error
  }
}

export type RequiredPluginSession = Awaited<ReturnType<typeof connectRequiredPlugin>>
