export * from './dto'
export * from './globals'
export * from './perms'
export * from './points'
export * from './protocol'
export * from './runtime'

export function definePlugin(definition: {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly permissions?: {
    readonly required?: readonly string[]
    readonly optional?: readonly string[]
  }
  readonly activate: PluginDefinition['activate']
}): PluginDefinition {
  return {
    manifest: {
      id: definition.id,
      name: definition.name,
      version: definition.version,
      min_app: '0.6.0',
      api: 1,
      license: 'MIT',
      permissions: {
        required: Object.freeze([...(definition.permissions?.required ?? [])]),
        optional: Object.freeze([...(definition.permissions?.optional ?? [])]),
      },
      parts: { worker: 'worker.js' },
    },
    activate: definition.activate,
  }
}
