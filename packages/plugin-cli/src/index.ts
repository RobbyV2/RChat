#!/usr/bin/env bun
import {
  createHash,
  createPrivateKey,
  createPublicKey,
  randomBytes,
  sign as cryptoSign,
  verify as cryptoVerify,
} from 'node:crypto'
import { inflateRawSync } from 'node:zlib'
import { cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { writePluginPackage } from '../../plugin/src/package_writer'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..', '..')
const template = join(root, 'templates', 'plugin')
const usage =
  'Usage: bun run plugin <new|doctor|check|plan|export|sign|verify|keygen> [path] [output] [key]'
const fail = (message: string): never => {
  console.error(message)
  process.exit(2)
}
const text = (path: string) => readFileSync(path, 'utf8')
const bytes = (path: string) => new Uint8Array(readFileSync(path))

const sha256 = (input: Uint8Array) => createHash('sha256').update(input).digest('hex')
const sha256Bytes = (input: Uint8Array) =>
  new Uint8Array(createHash('sha256').update(input).digest())
const utf8 = (input: string) => new TextEncoder().encode(input)
const base64url = (input: Uint8Array) => Buffer.from(input).toString('base64url')

const fromBase64url = (value: string, bytes: number) => {
  if (!new RegExp(`^[A-Za-z0-9_-]{${Math.ceil((bytes * 8) / 6)}}$`).test(value))
    fail('Signing keys and signatures must use unpadded base64url.')
  const decoded = new Uint8Array(Buffer.from(value, 'base64url'))
  if (decoded.length !== bytes || base64url(decoded) !== value)
    fail('Signing keys and signatures must use canonical base64url.')
  return decoded
}

// PKCS#8 and SubjectPublicKeyInfo wrappers for an Ed25519 raw seed/public key.
// Keeping the key file as a 32-byte base64url seed makes it portable between Bun and Node.
const ED25519_PRIVATE_PREFIX = Buffer.from('302e020100300506032b657004220420', 'hex')
const ED25519_PUBLIC_PREFIX = Buffer.from('302a300506032b6570032100', 'hex')
const privateKey = (seed: Uint8Array) =>
  createPrivateKey({
    key: Buffer.concat([ED25519_PRIVATE_PREFIX, Buffer.from(seed)]),
    format: 'der',
    type: 'pkcs8',
  })
const publicKey = (seed: Uint8Array) => {
  const der = createPublicKey(privateKey(seed)).export({ format: 'der', type: 'spki' })
  const bytes = Buffer.from(der)
  if (
    bytes.length !== ED25519_PUBLIC_PREFIX.length + 32 ||
    !bytes.subarray(0, ED25519_PUBLIC_PREFIX.length).equals(ED25519_PUBLIC_PREFIX)
  )
    fail('The runtime returned an unexpected Ed25519 public key.')
  return new Uint8Array(bytes.subarray(ED25519_PUBLIC_PREFIX.length))
}
const readSigningKey = (path: string) => fromBase64url(text(path).trim(), 32)
const signatureBody = (manifest: Uint8Array) =>
  Buffer.concat([Buffer.from('rchat-plugin-sig-v1\n'), Buffer.from(sha256Bytes(manifest))])
const signatureJson = (manifest: Uint8Array, seed: Uint8Array) => {
  const key = publicKey(seed)
  const sig = cryptoSign(null, signatureBody(manifest), privateKey(seed))
  return utf8(
    canonicalJson({ alg: 'ed25519', key: base64url(key), sig: base64url(new Uint8Array(sig)) })
  )
}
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

const crcTable = Uint32Array.from({ length: 256 }, (_, n) => {
  let value = n
  for (let i = 0; i < 8; i += 1) value = (value >>> 1) ^ (value & 1 ? 0xedb88320 : 0)
  return value
})
const crc32 = (input: Uint8Array) => {
  let value = -1
  for (const byte of input) value = crcTable[(value ^ byte) & 255] ^ (value >>> 8)
  return (value ^ -1) >>> 0
}

// The package writer emits a deliberately small ZIP dialect. Keep the reader strict and support
// deflate too so a package made by the web importer can be signed or checked by this CLI.
function readPackageArchive(path: string): { name: string; body: Uint8Array }[] {
  const input = bytes(path)
  try {
    const view = new DataView(input.buffer, input.byteOffset, input.byteLength)
    const eocd = input.length - 22
    if (eocd < 0 || view.getUint32(eocd, true) !== 0x06054b50)
      fail('The package is not a complete ZIP archive.')
    const count = view.getUint16(eocd + 10, true)
    const directorySize = view.getUint32(eocd + 12, true)
    const directoryOffset = view.getUint32(eocd + 16, true)
    if (
      !count ||
      count > 200 ||
      view.getUint16(eocd + 8, true) !== count ||
      view.getUint32(eocd + 4, true) !== 0 ||
      view.getUint16(eocd + 20, true) !== 0 ||
      directoryOffset + directorySize !== eocd
    )
      fail('The package uses an unsupported ZIP layout.')

    const decoder = new TextDecoder('utf-8', { fatal: true })
    const output: { name: string; body: Uint8Array }[] = []
    const names = new Set<string>()
    let at = directoryOffset
    let nextLocal = 0
    for (let index = 0; index < count; index += 1) {
      if (at + 46 > eocd || view.getUint32(at, true) !== 0x02014b50)
        fail('The package has an invalid central directory.')
      const flags = view.getUint16(at + 8, true)
      const method = view.getUint16(at + 10, true)
      const checksum = view.getUint32(at + 16, true)
      const packed = view.getUint32(at + 20, true)
      const size = view.getUint32(at + 24, true)
      const nameLength = view.getUint16(at + 28, true)
      const extraLength = view.getUint16(at + 30, true)
      const commentLength = view.getUint16(at + 32, true)
      const offset = view.getUint32(at + 42, true)
      if (
        flags & ~(method === 8 ? 0x806 : 0x800) ||
        (method !== 0 && method !== 8) ||
        at + 46 + nameLength + extraLength + commentLength > eocd ||
        offset + 30 > directoryOffset
      )
        fail('The package uses an unsupported ZIP entry.')
      const name = decoder.decode(input.subarray(at + 46, at + 46 + nameLength))
      if (
        !name ||
        names.has(name.toLowerCase()) ||
        name.split('/').some(piece => !/^[a-zA-Z0-9_.@+-]+$/.test(piece) || piece.endsWith('.'))
      )
        fail('The package has an unsafe or repeated file name.')
      names.add(name.toLowerCase())
      const localNameLength = view.getUint16(offset + 26, true)
      const localExtraLength = view.getUint16(offset + 28, true)
      if (
        view.getUint32(offset, true) !== 0x04034b50 ||
        view.getUint16(offset + 4, true) !== 20 ||
        view.getUint16(offset + 6, true) !== 0 ||
        view.getUint16(offset + 8, true) !== method ||
        view.getUint32(offset + 14, true) !== checksum ||
        view.getUint32(offset + 18, true) !== packed ||
        view.getUint32(offset + 22, true) !== size ||
        view.getUint16(offset + 26, true) !== nameLength ||
        view.getUint16(offset + 28, true) !== extraLength ||
        offset + 30 + localNameLength + localExtraLength + packed > directoryOffset
      )
        fail('The package has mismatched ZIP entries.')
      for (let i = 0; i < nameLength; i += 1)
        if (input[offset + 30 + i] !== input[at + 46 + i])
          fail('The package has mismatched ZIP names.')
      const packedBody = input.subarray(
        offset + 30 + localNameLength + localExtraLength,
        offset + 30 + localNameLength + localExtraLength + packed
      )
      const body = method === 8 ? new Uint8Array(inflateRawSync(packedBody)) : packedBody.slice()
      if (body.length !== size || crc32(body) !== checksum)
        fail('The package has a bad ZIP checksum.')
      output.push({ name, body })
      nextLocal = offset + 30 + localNameLength + localExtraLength + packed
      at += 46 + nameLength + extraLength + commentLength
    }
    if (at !== eocd || nextLocal !== directoryOffset) fail('The package has an invalid ZIP layout.')
    return output
  } catch (error) {
    if (error instanceof Error && /^(The package|Signing keys|The runtime)/.test(error.message))
      throw error
    fail('The package could not be read.')
  }
}

const packageEntries = (path: string) => readPackageArchive(path)
const packageMap = (entries: readonly { name: string; body: Uint8Array }[]) =>
  new Map(entries.map(entry => [entry.name, entry.body]))
const signatureKeyDer = (key: Uint8Array) =>
  createPublicKey({
    key: Buffer.concat([ED25519_PUBLIC_PREFIX, Buffer.from(key)]),
    format: 'der',
    type: 'spki',
  })

function verifyPackage(path: string) {
  const entries = packageEntries(path)
  const files = packageMap(entries)
  const manifest = files.get('manifest.json')
  const signed = files.get('SIGNATURE')
  if (!manifest || !signed) fail('The package must contain manifest.json and SIGNATURE.')
  let info: Record<string, unknown>
  let signature: Record<string, unknown>
  let manifestText = ''
  let signatureText = ''
  try {
    const decoder = new TextDecoder('utf-8', { fatal: true })
    manifestText = decoder.decode(manifest)
    signatureText = decoder.decode(signed)
    info = JSON.parse(manifestText)
    signature = JSON.parse(signatureText)
  } catch {
    fail('The package manifest or signature is not valid JSON.')
  }
  if (canonicalJson(info) !== manifestText || canonicalJson(signature) !== signatureText)
    fail('The package manifest or signature is not canonical JSON.')
  if (
    signature.alg !== 'ed25519' ||
    typeof signature.key !== 'string' ||
    typeof signature.sig !== 'string'
  )
    fail('The package signature uses an unsupported format.')
  const key = fromBase64url(signature.key, 32)
  const sig = fromBase64url(signature.sig, 64)
  if (!cryptoVerify(null, signatureBody(manifest), signatureKeyDer(key), Buffer.from(sig)))
    fail('The package signature could not be verified.')
  const hashes = info.files
  if (!hashes || typeof hashes !== 'object' || Array.isArray(hashes))
    fail('The package has no file hash list.')
  if (!files.has('BUILD.json')) fail('The package must contain BUILD.json.')
  const expected = new Set(['manifest.json', 'BUILD.json', 'SIGNATURE'])
  for (const [name, hash] of Object.entries(hashes as Record<string, unknown>)) {
    if (expected.has(name)) fail(`The file hash list cannot include reserved file ${name}.`)
    if (typeof hash !== 'string' || !/^[0-9a-f]{64}$/.test(hash)) fail(`Invalid hash for ${name}.`)
    const body = files.get(name)
    if (!body || sha256(body) !== hash) fail(`The package file hash does not match ${name}.`)
    expected.add(name)
  }
  if (entries.some(entry => !expected.has(entry.name)))
    fail('The package contains an unlisted file.')
  if (entries.length !== expected.size) fail('The package has a missing file hash.')
  const fingerprint = sha256(key).slice(0, 16)
  console.log(`Verified Ed25519 package signer ${fingerprint}`)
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

function exportPackage(dir = process.cwd(), output?: string, signingKey?: string) {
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
  const signature = signingKey ? signatureJson(manifest, readSigningKey(resolve(signingKey))) : null
  mkdirSync(dirname(destination), { recursive: true })
  const entries = [
    { name: 'BUILD.json', body: build },
    { name: 'manifest.json', body: manifest },
    { name: 'worker.js', body: built.worker },
  ]
  if (signature) entries.push({ name: 'SIGNATURE', body: signature })
  writeFileSync(destination, writePluginPackage(entries))
  console.log(destination)
}

function signPackage(input: string, keyPath: string, output?: string) {
  const entries = packageEntries(resolve(input))
  const files = packageMap(entries)
  const manifest = files.get('manifest.json')
  if (!manifest) fail('The package must contain manifest.json.')
  const signature = signatureJson(manifest, readSigningKey(resolve(keyPath)))
  const signed = entries.filter(entry => entry.name !== 'SIGNATURE')
  signed.push({ name: 'SIGNATURE', body: signature })
  const destination = output
    ? resolve(output)
    : `${resolve(input).replace(/\.rchat-plugin$/i, '')}.signed.rchat-plugin`
  mkdirSync(dirname(destination), { recursive: true })
  writeFileSync(destination, writePluginPackage(signed))
  console.log(destination)
}

function keygen(out = join(process.cwd(), 'plugin.key')) {
  const key = randomBytes(32)
  writeFileSync(out, `${base64url(key)}\n`, { mode: 0o600, flag: 'wx' })
  console.log(out)
}

const [command, arg, extra, fourth] = process.argv.slice(2)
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
      exportPackage(arg ? resolve(arg) : undefined, extra, fourth)
      break
    case 'sign':
      if (!arg || !extra) fail('Usage: bun run plugin sign <package> <key> [output]')
      signPackage(arg, extra, fourth)
      break
    case 'verify':
      if (!arg) fail('Usage: bun run plugin verify <package>')
      verifyPackage(arg)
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
