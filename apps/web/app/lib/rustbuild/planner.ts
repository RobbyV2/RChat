import { digestHex } from '../sha256'

export const RUST_TARGET = 'wasm32-wasip1'
export const MAX_SOURCE_BYTES = 64 * 1024 * 1024
export const MAX_CRATES = 300
export const MAX_GENERATED_FILE_BYTES = 4 * 1024 * 1024

export interface BuildDependency {
  readonly crate: string
  readonly extern: string
  readonly rlib: string
}

export interface BuildCrate {
  readonly name: string
  readonly root: string
  readonly edition?: string
  readonly crateType?: 'rlib' | 'cdylib'
  readonly dependencies?: readonly BuildDependency[]
  readonly cfgs?: readonly string[]
  readonly env?: Readonly<Record<string, string>>
  readonly generated?: readonly string[]
  readonly procMacro?: boolean
  readonly nativeLink?: boolean
}

export interface BuildPlan {
  readonly version: 1
  readonly toolchain: string
  readonly target?: string
  readonly root: string
  readonly crates: readonly BuildCrate[]
  readonly sourceHash?: string
  readonly problems?: readonly string[]
}

export interface RustcCommand {
  readonly program: 'rustc'
  readonly args: readonly string[]
  readonly env: Readonly<Record<string, string>>
}

const pathPart = /^[^/\\]+(?:\/[^/\\]+)*$/
const crateName = /^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/

const safeRelative = (value: unknown): value is string =>
  typeof value === 'string' &&
  value.length > 0 &&
  value.length <= 512 &&
  pathPart.test(value) &&
  !value.split('/').some(part => part === '.' || part === '..')

const sorted = (values: readonly string[] | undefined) => [...(values ?? [])].sort()

export function validateBuildPlan(value: unknown): BuildPlan {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new Error('Invalid build plan.')
  const raw = value as Record<string, unknown>
  if (raw.version !== 1 || typeof raw.toolchain !== 'string' || !raw.toolchain)
    throw new Error('Invalid build plan header.')
  if (typeof raw.root !== 'string' || !safeRelative(raw.root))
    throw new Error('Invalid build root.')
  const target = raw.target ?? RUST_TARGET
  if (target !== RUST_TARGET) throw new Error('Rust plugins must target wasm32-wasip1.')
  if (!Array.isArray(raw.crates) || raw.crates.length === 0 || raw.crates.length > MAX_CRATES)
    throw new Error('Invalid crate list.')
  const names = new Set<string>()
  const crates = raw.crates.map(item => {
    if (!item || typeof item !== 'object' || Array.isArray(item)) throw new Error('Invalid crate.')
    const crate = item as Record<string, unknown>
    if (typeof crate.name !== 'string' || !crateName.test(crate.name) || names.has(crate.name))
      throw new Error('Invalid crate name.')
    names.add(crate.name)
    if (typeof crate.root !== 'string' || !safeRelative(crate.root))
      throw new Error('Invalid crate root.')
    const type = crate.crateType ?? 'rlib'
    if (type !== 'rlib' && type !== 'cdylib') throw new Error('Invalid crate type.')
    const dependencies = crate.dependencies ?? []
    if (!Array.isArray(dependencies) || dependencies.length > MAX_CRATES)
      throw new Error('Invalid dependencies.')
    const deps = dependencies.map(dep => {
      if (!dep || typeof dep !== 'object' || Array.isArray(dep))
        throw new Error('Invalid dependency.')
      const value = dep as Record<string, unknown>
      if (
        typeof value.crate !== 'string' ||
        !crateName.test(value.crate) ||
        typeof value.extern !== 'string' ||
        !crateName.test(value.extern) ||
        typeof value.rlib !== 'string' ||
        !safeRelative(value.rlib)
      )
        throw new Error('Invalid dependency.')
      return { crate: value.crate, extern: value.extern, rlib: value.rlib }
    })
    const cfgs = crate.cfgs ?? []
    if (!Array.isArray(cfgs) || cfgs.some(v => typeof v !== 'string' || v.length > 256))
      throw new Error('Invalid cfg list.')
    const env = crate.env ?? {}
    if (!env || typeof env !== 'object' || Array.isArray(env))
      throw new Error('Invalid crate environment.')
    const checkedEnv: Record<string, string> = {}
    for (const [key, value] of Object.entries(env)) {
      if (!/^[A-Z][A-Z0-9_]{0,63}$/.test(key) || typeof value !== 'string' || value.length > 4096)
        throw new Error('Invalid crate environment.')
      checkedEnv[key] = value
    }
    const generated = crate.generated ?? []
    if (!Array.isArray(generated) || generated.some(v => !safeRelative(v)))
      throw new Error('Invalid generated file list.')
    if (crate.procMacro === true || crate.nativeLink === true)
      throw new Error('This source uses unsupported native build features.')
    return {
      name: crate.name,
      root: crate.root,
      edition: typeof crate.edition === 'string' ? crate.edition : undefined,
      crateType: type as 'rlib' | 'cdylib',
      dependencies: deps,
      cfgs: [...cfgs] as string[],
      env: checkedEnv,
      generated: [...generated] as string[],
    }
  })
  const sourceHash = raw.sourceHash
  if (
    sourceHash !== undefined &&
    (typeof sourceHash !== 'string' || !/^[0-9a-f]{64}$/.test(sourceHash))
  )
    throw new Error('Invalid source hash.')
  const problems = raw.problems
  if (
    problems !== undefined &&
    (!Array.isArray(problems) || problems.some(v => typeof v !== 'string'))
  )
    throw new Error('Invalid build problems.')
  return Object.freeze({
    version: 1,
    toolchain: raw.toolchain,
    target: RUST_TARGET,
    root: raw.root,
    crates: Object.freeze(crates),
    sourceHash,
    problems: problems ? Object.freeze([...problems] as string[]) : undefined,
  })
}

export function sourceHash(files: ReadonlyMap<string, Uint8Array>): string {
  const names = [...files.keys()].sort()
  let size = 0
  const encoder = new TextEncoder()
  const chunks: Uint8Array[] = []
  for (const name of names) {
    if (!safeRelative(name)) throw new Error('Invalid source file path.')
    const bytes = files.get(name)!
    size += bytes.length
    if (size > MAX_SOURCE_BYTES) throw new Error('Plugin source is too large.')
    const header = encoder.encode(`${name}\0${bytes.length}\0`)
    chunks.push(header, bytes)
  }
  const combined = new Uint8Array(chunks.reduce((n, chunk) => n + chunk.length, 0))
  let at = 0
  for (const chunk of chunks) {
    combined.set(chunk, at)
    at += chunk.length
  }
  return digestHex(combined)
}

export function rustcCommand(plan: BuildPlan, crate: BuildCrate, root = '/plugin'): RustcCommand {
  const args = [crate.root, '--target', plan.target ?? RUST_TARGET, '--crate-name', crate.name]
  if (crate.edition) args.push('--edition', crate.edition)
  args.push(
    '--crate-type',
    crate.crateType ?? 'rlib',
    '-C',
    'opt-level=s',
    '-C',
    'codegen-units=1',
    '-C',
    'strip=symbols'
  )
  if (crate.crateType === 'cdylib') args.push('-C', 'panic=abort', '-C', 'lto=fat')
  args.push('--remap-path-prefix', `${root}=/plugin`)
  for (const cfg of sorted(crate.cfgs)) args.push('--cfg', cfg)
  for (const dep of [...(crate.dependencies ?? [])].sort((a, b) =>
    a.extern.localeCompare(b.extern)
  ))
    args.push('--extern', `${dep.extern}=${dep.rlib}`)
  return { program: 'rustc', args, env: rustcEnv(plan, crate, root) }
}

export function rustcEnv(plan: BuildPlan, crate: BuildCrate, root = '/plugin') {
  return Object.freeze({
    ...crate.env,
    CARGO_CRATE_NAME: crate.name,
    CARGO_MANIFEST_DIR: root,
    RCHAT_TOOLCHAIN: plan.toolchain,
    RCHAT_TARGET: plan.target ?? RUST_TARGET,
  })
}
