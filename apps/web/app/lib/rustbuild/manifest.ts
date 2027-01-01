import { digestHex, validSha256 } from '../sha256'

export interface ToolchainManifest {
  readonly id: string
  readonly rust: string
  readonly target: 'wasm32-wasip1'
  readonly archive: string
  readonly size: number
  readonly files: Readonly<Record<string, string>>
  readonly signature?: string
}

export interface BuildFingerprint {
  readonly toolchain: string | null
  readonly esbuild?: string | null
  readonly manifest: string
  readonly files: Readonly<Record<string, string>>
  readonly sourceHash: string
}

export type BuildComparison =
  | { readonly kind: 'matches' }
  | { readonly kind: 'differs'; readonly files: readonly string[] }
  | {
      readonly kind: 'cant-compare'
      readonly why: 'not-reproducible' | 'builder' | 'source' | 'no-release'
    }

const idPattern = /^rchat-rust-[0-9]+\.[0-9]+\.[0-9]+-r[0-9]+$/
const pathPattern = /^[^/\\]+(?:\/[^/\\]+)*$/

export function validateToolchainManifest(value: unknown): ToolchainManifest {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new Error('Invalid toolchain manifest.')
  const raw = value as Record<string, unknown>
  if (
    typeof raw.id !== 'string' ||
    !idPattern.test(raw.id) ||
    typeof raw.rust !== 'string' ||
    !/^1\.[0-9]+\.[0-9]+$/.test(raw.rust) ||
    raw.target !== 'wasm32-wasip1' ||
    typeof raw.archive !== 'string' ||
    !pathPattern.test(raw.archive) ||
    typeof raw.size !== 'number' ||
    !Number.isSafeInteger(raw.size) ||
    raw.size <= 0 ||
    raw.size > 512 * 1024 * 1024
  )
    throw new Error('Invalid toolchain manifest.')
  const files = raw.files
  if (!files || typeof files !== 'object' || Array.isArray(files))
    throw new Error('Invalid toolchain files.')
  const checked: Record<string, string> = {}
  for (const [path, hash] of Object.entries(files)) {
    if (!pathPattern.test(path) || !validSha256(hash)) throw new Error('Invalid toolchain file.')
    checked[path] = hash
  }
  if (!Object.keys(checked).length) throw new Error('Invalid toolchain files.')
  if (
    raw.signature !== undefined &&
    (typeof raw.signature !== 'string' || raw.signature.length > 1024)
  )
    throw new Error('Invalid toolchain signature.')
  return Object.freeze({
    id: raw.id,
    rust: raw.rust,
    target: 'wasm32-wasip1',
    archive: raw.archive,
    size: raw.size,
    files: Object.freeze(checked),
    signature: raw.signature,
  })
}

export function verifyToolchainFiles(
  manifest: ToolchainManifest,
  files: ReadonlyMap<string, Uint8Array>
) {
  for (const [name, expected] of Object.entries(manifest.files)) {
    const bytes = files.get(name)
    if (!bytes || digestHex(bytes) !== expected) return false
  }
  return true
}

export function compareBuild(
  local: BuildFingerprint,
  release: BuildFingerprint | null,
  reproducible: readonly string[]
): BuildComparison {
  if (!release) return { kind: 'cant-compare', why: 'no-release' }
  if (local.sourceHash !== release.sourceHash) return { kind: 'cant-compare', why: 'source' }
  if (local.toolchain !== release.toolchain || local.esbuild !== release.esbuild)
    return { kind: 'cant-compare', why: 'builder' }
  if (local.toolchain && !reproducible.includes(local.toolchain))
    return { kind: 'cant-compare', why: 'not-reproducible' }
  const names = new Set([
    ...Object.keys(local.files),
    ...Object.keys(release.files),
    'manifest.json',
  ])
  const files = [...names]
    .filter(name =>
      name === 'manifest.json'
        ? local.manifest !== release.manifest
        : local.files[name] !== release.files[name]
    )
    .sort()
  return files.length ? { kind: 'differs', files } : { kind: 'matches' }
}
