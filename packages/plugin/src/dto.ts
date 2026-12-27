export interface PluginManifest {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly min_app: string
  readonly api: 1
  readonly license: string
  readonly permissions: {
    readonly required: readonly string[]
    readonly optional: readonly string[]
  }
  readonly abi?: 'rchat-1'
  readonly parts: {
    readonly worker: 'worker.js'
    readonly page?: string
    readonly wasm?: 'plugin.wasm'
  }
}

export interface PluginContext {
  readonly plugin: PluginManifest
  readonly api?: { call<T = unknown>(path: string, input?: unknown): Promise<T> }
  readonly storage?: {
    get<T = unknown>(key: string): Promise<T | null>
    set(key: string, value: unknown): Promise<void>
    remove(key: string): Promise<void>
  }
  readonly ui?: {
    toast(message: string): Promise<void>
    registerAction(id: string, label: string, run: () => void | Promise<void>): () => void
  }
  readonly hooks?: {
    on(point: string, handler: (value: unknown) => unknown | Promise<unknown>): () => void
  }
}

export interface PluginDefinition {
  readonly manifest: PluginManifest
  readonly activate: (context: PluginContext) => void | Promise<void>
}
