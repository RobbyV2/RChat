export interface PagePluginContext {
  readonly app: { readonly version: string }
  readonly ui: { registerComponent(name: string, component: unknown): () => void }
  readonly api: { call<T = unknown>(path: string, input?: unknown): Promise<T> }
}
