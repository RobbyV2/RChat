import type { PluginManifest } from './dto'

const id = /^[a-z][a-z0-9-]{1,39}$/
const version = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/
const digest = /^[a-f0-9]{64}$/
const key = /^[a-z][a-z0-9_.-]{0,63}$/

export class ManifestError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'ManifestError'
  }
}

const record = (value: unknown, label: string): Record<string, unknown> => {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new ManifestError(`${label} must be an object`)
  return value as Record<string, unknown>
}
const text = (value: unknown, label: string, max: number) => {
  if (typeof value !== 'string' || value.length === 0 || value.length > max)
    throw new ManifestError(`${label} is invalid`)
  return value
}
const list = (value: unknown, label: string) => {
  if (
    !Array.isArray(value) ||
    value.length > 128 ||
    value.some(item => typeof item !== 'string' || item.length === 0 || item.length > 260)
  )
    throw new ManifestError(`${label} is invalid`)
  return Object.freeze([...new Set(value)])
}
const exactKeys = (value: Record<string, unknown>, allowed: readonly string[], label: string) => {
  for (const field of Object.keys(value))
    if (!allowed.includes(field)) throw new ManifestError(`${label} has an unknown field`)
}

export function parseManifest(value: unknown): PluginManifest {
  const body = record(value, 'manifest')
  exactKeys(
    body,
    ['id', 'name', 'version', 'min_app', 'api', 'abi', 'license', 'permissions', 'parts', 'files'],
    'manifest'
  )
  const pluginId = text(body.id, 'id', 40)
  if (!id.test(pluginId)) throw new ManifestError('id is invalid')
  const pluginVersion = text(body.version, 'version', 128)
  const minApp = text(body.min_app, 'min_app', 128)
  if (!version.test(pluginVersion) || !version.test(minApp))
    throw new ManifestError('version is invalid')
  if (body.api !== 1) throw new ManifestError('unsupported plugin API')
  const permissions = record(body.permissions, 'permissions')
  exactKeys(permissions, ['required', 'optional'], 'permissions')
  const parts = record(body.parts, 'parts')
  exactKeys(parts, ['worker', 'page', 'wasm'], 'parts')
  if (parts.worker !== 'worker.js' || parts.page !== undefined)
    throw new ManifestError('isolated plugins only use worker.js')
  const files = record(body.files, 'files')
  const wasm = parts.wasm === 'plugin.wasm'
  if (
    (parts.wasm !== undefined && !wasm) ||
    body.abi !== (wasm ? 'rchat-1' : undefined) ||
    wasm !== Object.hasOwn(files, 'plugin.wasm') ||
    !Object.hasOwn(files, 'worker.js')
  )
    throw new ManifestError('plugin parts, ABI and file hashes must agree')
  for (const [name, checksum] of Object.entries(files)) {
    if (!key.test(name) && !/^assets\/[a-zA-Z0-9_.@+-]+$/.test(name))
      throw new ManifestError('file name is invalid')
    if (typeof checksum !== 'string' || !digest.test(checksum))
      throw new ManifestError('file checksum is invalid')
  }
  return Object.freeze({
    id: pluginId,
    name: text(body.name, 'name', 40),
    version: pluginVersion,
    min_app: minApp,
    api: 1,
    license: text(body.license, 'license', 128),
    permissions: Object.freeze({
      required: list(permissions.required, 'required permissions'),
      optional: list(permissions.optional, 'optional permissions'),
    }),
    ...(wasm && { abi: 'rchat-1' as const }),
    parts: Object.freeze({
      worker: 'worker.js' as const,
      ...(wasm && { wasm: 'plugin.wasm' as const }),
    }),
  })
}
