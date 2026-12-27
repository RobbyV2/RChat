// Inspect the operator's local Rust crates before asking Cargo to run any code.
import { createHash } from 'node:crypto'
import {
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { join, relative, resolve, sep } from 'node:path'

type Table = Record<string, unknown>
export type Plugin = {
  id: string
  name: string
  version: string
  tier: 'stable' | 'unstable'
  source: string
  hash: string
  features: string[]
}

export const manifest = 'server-plugins.toml'
export const lockfile = 'server-plugins.lock'
// The generated Rust workspace contains source. Keep it alongside operator
// files, separate from Cargo's disposable compiler output.
export const generated = 'plugins/local/.launcher'
const apiPath = 'crates/server-api'

export function read(file: string) {
  if (!lstatSync(file).isFile()) throw new Error(`Expected a regular file at ${file}`)
  return readFileSync(file, 'utf8')
}

export function optional(file: string) {
  return lstatSync(file, { throwIfNoEntry: false }) ? read(file) : undefined
}

// Never follow a link when replacing operator state or generating launcher files.
export function write(file: string, content: string) {
  if (optional(file) === content) return
  const tmp = `${file}.${crypto.randomUUID()}.tmp`
  try {
    writeFileSync(tmp, content, { flag: 'wx' })
    renameSync(tmp, file)
  } finally {
    rmSync(tmp, { force: true })
  }
}

export function directory(root: string, path: string, create = false) {
  let current = root
  for (const part of path.split('/')) {
    if (!/^[a-zA-Z0-9_.-]+$/.test(part) || part === '.' || part === '..')
      throw new Error(`Invalid local path: ${path}`)
    current = join(current, part)
    if (create && !lstatSync(current, { throwIfNoEntry: false })) mkdirSync(current)
    if (!lstatSync(current).isDirectory())
      throw new Error(`Expected a directory without symlinks: ${current}`)
  }
  return current
}

export function localPath(path: unknown) {
  if (
    typeof path !== 'string' ||
    !/^(?:plugins\/(?:local|examples)\/.+|templates\/server-plugin)$/.test(path) ||
    path.split('/').some(part => !/^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$/.test(part))
  )
    throw new Error(
      'Use a local path under plugins/local/ or plugins/examples/, or templates/server-plugin'
    )
  return path
}

function table(value: unknown, label: string, keys?: string[]): Table {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new Error(`Expected a table for ${label}`)
  if (keys) {
    for (const key of Object.keys(value))
      if (!keys.includes(key)) throw new Error(`Unknown key '${key}' in ${label}`)
  }
  return value as Table
}

export function parse(content: string, path: string) {
  try {
    return table(Bun.TOML.parse(content), path)
  } catch (error) {
    throw new Error(`${path}: ${error}`, { cause: error })
  }
}

export function validateId(value: unknown, others: string[]) {
  if (
    typeof value !== 'string' ||
    !/^[a-z][a-z0-9_]{1,23}$/.test(value) ||
    /^(core|rchat|admin|x)/.test(value)
  )
    throw new Error(`Invalid or reserved plugin id: ${value}`)
  for (const id of others) {
    if (id === value) throw new Error(`Duplicate plugin id: ${id}`)
    if (value.startsWith(id + '_') || id.startsWith(value + '_'))
      throw new Error(`Overlapping table prefixes: ${id} and ${value}`)
  }
  return value
}

function stable(value: unknown, label: string) {
  if (typeof value !== 'string' || !/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(value))
    throw new Error(`${label} needs a stable major.minor.patch version`)
  return value
}

// Cargo joins comparators with commas and treats an unadorned version as a caret
// requirement. Check the grammar first, since Bun treats some malformed ranges as '*'.
function compatible(actual: string, range: unknown, label: string) {
  if (typeof range !== 'string') throw new Error(`Missing version requirement for ${label}`)
  for (const item of range.split(',')) {
    const match = /^(>=|<=|=|>|<|\^|~)?\s*((?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){0,2})$/.exec(
      item.trim()
    )
    if (!match || !Bun.semver.satisfies(actual, (match[1] ?? '^') + match[2]))
      throw new Error(`${label} requires '${range}', this checkout provides ${actual}`)
  }
}

function features(value: unknown, label: string): string[] {
  if (value === undefined) return []
  if (
    !Array.isArray(value) ||
    value.some(f => typeof f !== 'string' || !/^[a-zA-Z0-9_+-]+$/.test(f)) ||
    new Set(value).size !== value.length
  )
    throw new Error(`Expected unique local feature names in ${label}`)
  return value
}

function crate(dir: string) {
  const file = join(dir, 'Cargo.toml')
  const cargo = parse(read(file), file)
  const pkg = table(cargo.package, file)
  if (typeof pkg.name !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(pkg.name))
    throw new Error(`Invalid package name in ${file}`)
  return { cargo, pkg, name: pkg.name, version: stable(pkg.version, file) }
}

export function sha256(value: string) {
  return createHash('sha256').update(value).digest('hex')
}

// Hash paths and contents with explicit lengths. Never trust a crate's own
// include/exclude list to decide which Rust sources are covered by a pin.
function digest(dir: string) {
  const h = createHash('sha256')
  function visit(prefix: string) {
    for (const file of readdirSync(join(dir, prefix)).sort()) {
      if (
        (!prefix && ['.git', 'target', 'Cargo.lock'].includes(file)) ||
        /(?:~|\.swp|\.rs\.bk)$/.test(file)
      )
        continue
      const path = prefix + file
      const full = join(dir, path)
      const stat = lstatSync(full)
      if (stat.isDirectory()) visit(path + '/')
      else if (stat.isFile()) {
        const bytes = readFileSync(full)
        h.update(JSON.stringify([path, bytes.length])).update(bytes)
      } else throw new Error(`Refusing symlink or special file: ${full}`)
    }
  }
  visit('')
  return h.digest('hex')
}

// The kit supports the checked-out API and local helpers. No path crate may
// introduce a registry, git dependency, or additional server dependency.
function sources(root: string, path: string, api: string) {
  const hashes = new Map<string, string>()
  let tier: Plugin['tier'] = 'stable'
  function visit(source: string) {
    const dir = directory(root, source)
    const info = crate(dir)
    if (hashes.has(source)) return info
    hashes.set(source, digest(dir))
    const { pkg, cargo } = info
    const unsupported = [
      'target',
      'test',
      'bench',
      'bin',
      'example',
      'build-dependencies',
      'dev-dependencies',
      'build_dependencies',
      'dev_dependencies',
    ]
    if (
      unsupported.some(key => Object.hasOwn(cargo, key)) ||
      pkg.workspace ||
      pkg.build ||
      lstatSync(join(dir, 'build.rs'), { throwIfNoEntry: false })
    )
      throw new Error(
        `${source}: use a library with local dependencies, default targets and no build scripts`
      )
    const lib = table(cargo.lib ?? {}, source)
    if (lib.path !== undefined && lib.path !== 'src/lib.rs')
      throw new Error(`${source}: use src/lib.rs as the library entry point`)
    read(join(directory(dir, 'src'), 'lib.rs'))
    const declared = table(cargo.features ?? {}, source)
    for (const [key, value] of Object.entries(declared)) features(value, `${source} feature ${key}`)
    const deps = table(cargo.dependencies ?? {}, source)
    if (source === path && !Object.hasOwn(deps, 'rchat-server-api'))
      throw new Error(`${source}: depend directly on the local rchat-server-api`)
    for (const [name, value] of Object.entries(deps)) {
      const label = `${source} dependency ${name}`
      const edge = table(value, label, ['path', 'version', 'features', 'default-features'])
      // Only leading parent components are needed. Do not lexically collapse
      // "symlink/../" into a different directory from the one Cargo would read.
      if (
        typeof edge.path !== 'string' ||
        !/^(?:\.\.\/)*(?:[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\/)*[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$/.test(
          edge.path
        )
      )
        throw new Error(`${label}: invalid local dependency path`)
      const target = relative(root, resolve(dir, edge.path)).split(sep).join('/')
      const selected = features(edge.features, label)
      if (name === 'rchat-server-api') {
        if (target !== apiPath) throw new Error(`${label} must point to ${apiPath}`)
        compatible(api, edge.version, label)
        if (selected.length) {
          if (source !== path || selected.length !== 1 || selected[0] !== 'unstable')
            throw new Error(`${label}: only a plugin may select the unstable feature`)
          tier = 'unstable'
        }
        if (!hashes.has(target)) hashes.set(target, digest(directory(root, target)))
      } else {
        const helper = visit(localPath(target))
        if (name !== helper.name) throw new Error(`${label} points to package ${helper.name}`)
        if (edge.version !== undefined) compatible(helper.version, edge.version, label)
      }
    }
    return info
  }
  const info = visit(path)
  return { ...info, tier: tier as Plugin['tier'], hashes: [...hashes].sort() }
}

export function inspect(root: string) {
  const file = join(root, manifest)
  const config = table(parse(optional(file) ?? '', file), manifest, ['plugin', 'build'])
  const build = table(config.build ?? {}, '[build]', ['allow_changes', 'desktop'])
  for (const [key, value] of Object.entries(build))
    if (value !== false) throw new Error(`This offline server build requires ${key} = false`)
  const entries = config.plugin ?? []
  if (!Array.isArray(entries)) throw new Error('Use one [[plugin]] table per plugin')
  if (entries.length > 128) throw new Error('Too many server plugins (limit 128)')
  const serverCrate = crate(directory(root, 'apps/server'))
  const apiCrate = crate(directory(root, apiPath))
  if (serverCrate.name !== 'rchat-server' || apiCrate.name !== 'rchat-server-api')
    throw new Error('Expected the RChat server and API in this checkout')
  const server = serverCrate.version
  const api = apiCrate.version
  const plugins: Plugin[] = []
  for (const [index, value] of entries.entries()) {
    const label = `[[plugin]] ${index + 1}`
    const entry = table(value, label, ['path', 'features', 'id', 'version', 'sha256'])
    const path = localPath(entry.path)
    const { cargo, pkg, name, version, tier, hashes } = sources(root, path, api)
    const metadata = table(table(pkg.metadata ?? {}, path).rchat ?? {}, path, ['id', 'server'])
    const id = validateId(
      metadata.id ?? name.replaceAll('-', '_'),
      plugins.map(p => p.id)
    )
    if (metadata.server !== undefined) compatible(server, metadata.server, `${id} server`)
    const selected = features(entry.features, label)
    const declared = table(cargo.features ?? {}, path)
    for (const feature of selected)
      if (!Object.hasOwn(declared, feature)) throw new Error(`${id}: unknown feature '${feature}'`)
    const hash = sha256('rchat-server-plugin-1\n' + JSON.stringify([id, version, selected, hashes]))
    for (const [key, actual] of Object.entries({ id, version, sha256: hash }))
      if (entry[key] !== undefined && entry[key] !== actual)
        throw new Error(`${label}: pinned ${key} differs from ${path} (actual ${actual})`)
    plugins.push({ id, name, version, tier, source: `path:${path}`, hash, features: selected })
  }
  return { server, api, plugins }
}
