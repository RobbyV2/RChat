#!/usr/bin/env bun
import { createHash, randomBytes } from 'node:crypto'
import { cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { writePluginPackage } from '../../plugin/src/package_writer'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..', '..')
const template = join(root, 'templates', 'plugin')
const usage = 'Usage: bun run plugin <new|doctor|check|plan|export|keygen> [path] [output]'
const fail = (message: string): never => {
  console.error(message)
  process.exit(2)
}
const text = (path: string) => readFileSync(path, 'utf8')
const bytes = (path: string) => new Uint8Array(readFileSync(path))

const sha256 = (input: Uint8Array) => createHash('sha256').update(input).digest('hex')
const utf8 = (input: string) => new TextEncoder().encode(input)
const canonicalJson = (value: unknown): string => {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`
  if (value && typeof value === 'object') {
    return `{${Object.keys(value as Record<string, unknown>)
      .sort()
      .map(
        key => `${JSON.stringify(key)}:${canonicalJson((value as Record<string, unknown>)[key])}`
      )
      .join(',')}}`
  }
  return JSON.stringify(value) ?? 'null'
}

interface PluginMetadata {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly min_app: string
  readonly license: string
  readonly required: readonly string[]
  readonly optional: readonly string[]
}

interface BuildPlan {
  readonly version: 1
  readonly plugin: { readonly id: string; readonly version: string }
  readonly entry: 'worker.js'
  readonly files: readonly { readonly path: 'worker.js'; readonly sha256: string }[]
}

const tomlString = (source: string, key: string) => {
  const value = source.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, 'm'))?.[1]
  if (!value) fail(`plugin.toml is missing ${key}.`)
  return value
}

const tomlList = (source: string, key: string) => {
  const raw = source.match(new RegExp(`^${key}\\s*=\\s*\\[([^\\]]*)\\]`, 'm'))?.[1]
  if (raw === undefined) fail(`plugin.toml is missing ${key}.`)
  return [...raw.matchAll(/"([^"]*)"/g)].map(match => match[1])
}

const metadata = (dir: string): PluginMetadata => {
  const source = text(join(dir, 'plugin.toml'))
  const id = tomlString(source, 'id')
  if (!/^[a-z][a-z0-9-]{1,39}$/.test(id))
    fail('Plugin ids use lowercase letters, numbers and hyphens.')
  return {
    id,
    name: tomlString(source, 'name'),
    version: tomlString(source, 'version'),
    min_app: tomlString(source, 'min_app'),
    license: tomlString(source, 'license'),
    required: tomlList(source, 'permissions'),
    optional: [],
  }
}

const workerPath = (dir: string) => {
  const candidates = [
    'dist/worker.js',
    'worker.js',
    'web/worker.js',
    'src/worker.js',
    'src/worker.ts',
    'web/worker.ts',
  ]
  const path = candidates.map(name => join(dir, name)).find(existsSync)
  if (!path) fail('A plugin worker is required at src/worker.ts or worker.js.')
  return path
}

const buildPlan = (
  dir: string
): { metadata: PluginMetadata; worker: Uint8Array; plan: BuildPlan } => {
  const info = metadata(dir)
  const worker = bytes(workerPath(dir))
  return {
    metadata: info,
    worker,
    plan: {
      version: 1,
      plugin: { id: info.id, version: info.version },
      entry: 'worker.js',
      files: [{ path: 'worker.js', sha256: sha256(worker) }],
    },
  }
}

const planJson = (plan: BuildPlan) => `${JSON.stringify(plan, null, 2)}\n`

function newPlugin(id = 'my-plugin', destination = join(process.cwd(), id)) {
  if (!/^[a-z][a-z0-9-]{1,39}$/.test(id))
    fail('Plugin ids use lowercase letters, numbers and hyphens.')
  if (existsSync(destination)) fail(`Destination already exists: ${destination}`)
  cpSync(template, destination, { recursive: true })
  const manifest = join(destination, 'plugin.toml')
  writeFileSync(
    manifest,
    text(manifest).replaceAll('example-plugin', id).replaceAll('Example plugin', id)
  )
  console.log(destination)
}

function doctor(dir = process.cwd()) {
  const manifest = join(dir, 'plugin.toml')
  if (!existsSync(manifest)) fail('plugin.toml is missing.')
  const packagePath = join(dir, 'package.json')
  if (existsSync(packagePath)) {
    const packageText = text(packagePath)
    if (/"@rchat\/(plugin|plugin-test)"\s*:\s*"(?!file:)/.test(packageText))
      fail('RChat SDK dependencies must use local file: paths.')
  }
  if (!existsSync(join(dir, 'web')) && !existsSync(join(dir, 'src')))
    fail('A plugin needs src or web source.')
  console.log('Plugin project is valid.')
}

function check(dir = process.cwd()) {
  doctor(dir)
  const manifest = text(join(dir, 'plugin.toml'))
  for (const field of ['id', 'name', 'version', 'min_app', 'license'])
    if (!new RegExp(`^${field}\\s*=`, 'm').test(manifest)) fail(`plugin.toml is missing ${field}.`)
  console.log('Plugin manifest is complete.')
}

function plan(dir = process.cwd()) {
  doctor(dir)
  const built = buildPlan(dir)
  const output = join(dir, 'rchat-build.json')
  writeFileSync(output, planJson(built.plan))
  console.log(output)
}

function exportPackage(dir = process.cwd(), output?: string) {
  doctor(dir)
  const built = buildPlan(dir)
  const build = utf8(planJson(built.plan))
  const manifest = utf8(
    canonicalJson({
      id: built.metadata.id,
      name: built.metadata.name,
      version: built.metadata.version,
      min_app: built.metadata.min_app,
      api: 1,
      license: built.metadata.license,
      permissions: { required: built.metadata.required, optional: built.metadata.optional },
      parts: { worker: 'worker.js' },
      files: { 'worker.js': built.plan.files[0].sha256 },
    })
  )
  const destination = output
    ? resolve(output)
    : join(dir, `${built.metadata.id}-${built.metadata.version}.rchat-plugin`)
  mkdirSync(dirname(destination), { recursive: true })
  writeFileSync(
    destination,
    writePluginPackage([
      { name: 'BUILD.json', body: build },
      { name: 'manifest.json', body: manifest },
      { name: 'worker.js', body: built.worker },
    ])
  )
  console.log(destination)
}

function keygen(out = join(process.cwd(), 'plugin.key')) {
  const key = randomBytes(32).toString('base64url')
  writeFileSync(out, `${key}\n`, { mode: 0o600 })
  console.log(out)
}

const [command, arg, extra] = process.argv.slice(2)
try {
  switch (command) {
    case 'new':
      newPlugin(arg, extra ? resolve(extra) : undefined)
      break
    case 'doctor':
      doctor(arg ? resolve(arg) : undefined)
      break
    case 'check':
      check(arg ? resolve(arg) : undefined)
      break
    case 'plan':
      plan(arg ? resolve(arg) : undefined)
      break
    case 'export':
      exportPackage(arg ? resolve(arg) : undefined, extra)
      break
    case 'keygen':
      keygen(arg ? resolve(arg) : undefined)
      break
    default:
      fail(usage)
  }
} catch (error) {
  fail(error instanceof Error ? error.message : String(error))
}
