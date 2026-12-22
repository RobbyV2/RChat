import type { PluginContext } from './dto'

export interface CapabilityPorts {
  readonly api: PluginContext['api']
  readonly storage: PluginContext['storage']
  readonly ui: PluginContext['ui']
  readonly hooks: PluginContext['hooks']
}

const hasAny = (grants: readonly string[], values: readonly string[]) =>
  values.some(value => grants.includes(value))

export function capabilitiesFor(
  grants: readonly string[],
  ports: CapabilityPorts
): Partial<PluginContext> {
  const capabilities: {
    api?: PluginContext['api']
    storage?: PluginContext['storage']
    ui?: PluginContext['ui']
    hooks?: PluginContext['hooks']
  } = {}
  if (hasAny(grants, ['account:api', 'read:messages', 'act:send'])) capabilities.api = ports.api
  if (grants.includes('storage:local')) capabilities.storage = ports.storage
  if (hasAny(grants, ['ui:actions', 'ui:slots', 'ui:settings'])) capabilities.ui = ports.ui
  if (grants.some(grant => grant.startsWith('hook:') || grant.startsWith('read:')))
    capabilities.hooks = ports.hooks
  return Object.freeze(capabilities)
}
