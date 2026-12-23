import { writePluginPackage } from '@rchat/plugin/package_writer'
import { canonicalData } from '../../packages/value'
import { digestHex } from '../../sha256'
import { parseManifest } from '@rchat/plugin/manifest'

const encoder = new TextEncoder()
const MAX_SOURCE = 8 * 1024 * 1024

export interface SourcePluginInput {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly minApp?: string
  readonly license?: string
  readonly requiredPermissions?: readonly string[]
  readonly optionalPermissions?: readonly string[]
  readonly worker: string
}

export interface SourceBuildResult {
  readonly package: Uint8Array
  readonly manifest: Uint8Array
  readonly build: Uint8Array
  readonly worker: Uint8Array
  readonly hash: string
}

/**
 * Build the browser-safe JavaScript worker package. This deliberately performs no evaluation or
 * transpilation. Authors can inspect the source before export, and the resulting worker is still
 * checked by the normal package inspector when installed.
 */
export function buildSourcePlugin(input: SourcePluginInput): SourceBuildResult {
  const worker = encoder.encode(input.worker)
  if (worker.length === 0) throw new Error('Worker source is required.')
  if (worker.length > MAX_SOURCE) throw new Error('Worker source is too large.')
  const hash = digestHex(worker)
  const rawManifest = {
    id: input.id,
    name: input.name,
    version: input.version,
    min_app: input.minApp ?? '0.6.0',
    api: 1 as const,
    license: input.license ?? 'MIT',
    permissions: {
      required: [...(input.requiredPermissions ?? [])],
      optional: [...(input.optionalPermissions ?? [])],
    },
    parts: { worker: 'worker.js' as const },
    files: { 'worker.js': hash },
  }
  parseManifest(rawManifest)
  const manifest = canonicalData(rawManifest)
  const build = encoder.encode(
    `${JSON.stringify({
      version: 1,
      plugin: { id: rawManifest.id, version: rawManifest.version },
      entry: 'worker.js',
      files: [{ path: 'worker.js', sha256: hash }],
    })}\n`
  )
  const archive = writePluginPackage([
    { name: 'BUILD.json', body: build },
    { name: 'manifest.json', body: manifest },
    { name: 'worker.js', body: worker },
  ])
  return { package: archive, manifest, build, worker, hash }
}

export const sourcePluginFileName = (id: string, version: string) => `${id}-${version}.rchat-plugin`
