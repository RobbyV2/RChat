#!/usr/bin/env bun
import { createHash, randomBytes } from 'node:crypto'
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..', '..')
const template = join(root, 'templates', 'plugin')
const usage = 'Usage: bun run plugin <new|doctor|check|keygen> [path]'
const fail = (message: string): never => {
  console.error(message)
  process.exit(2)
}
const text = (path: string) => readFileSync(path, 'utf8')
const files = (dir: string): string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name)
    return entry.isDirectory() ? files(path) : [path]
  })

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
    case 'keygen':
      keygen(arg ? resolve(arg) : undefined)
      break
    default:
      fail(usage)
  }
} catch (error) {
  fail(error instanceof Error ? error.message : String(error))
}
