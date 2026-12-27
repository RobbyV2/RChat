// Offline only. Neither a plugin nor the input directory supplies the trust pins.
import { createHash } from 'node:crypto'
import {
  closeSync,
  constants,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  readSync,
  rmdirSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { parseArgs } from 'node:util'
import { gzipSync } from 'node:zlib'
import { canonicalData } from '../apps/web/app/lib/packages/value'
import {
  loadRustToolchain,
  readToolchainManifest,
  rustFiles,
} from '../apps/web/app/lib/plugins/build/toolchain'
import { validSha256 } from '../apps/web/app/lib/sha256'

const usage = `bun scripts/plugin_toolchain.ts prepare RAW_DIR --id ID --rustc-sha256 SHA256 --sysroot-sha256 SHA256 --out NEW_DIR
bun scripts/plugin_toolchain.ts verify DIR --manifest-sha256 SHA256 [--out NEW_DIR]

Supply independently trusted lowercase SHA-256 digests. RAW_DIR must contain rustc.wasm
and sysroot.tar. Verification reads manifest.json, rustc.wasm.gz and sysroot.tar.gz.
Only --out creates a directory. No downloads, execution or release approval.`

const MiB = 1024 * 1024
const digest = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex')

function pin(value: string | undefined, name: string) {
  if (!validSha256(value)) throw new Error(`Supply an independent SHA-256 for ${name}.`)
  return value
}

// Read a bounded snapshot. A growing file must never inflate the allocation, and
// the bytes written to the destination must be the exact bytes we checked.
function read(dir: string, name: string, max: number) {
  const path = join(dir, name)
  if (!lstatSync(path).isFile()) throw new Error(`Expected a regular file for ${name}.`)
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    if (!stat.isFile() || !stat.size || stat.size > max)
      throw new Error(`Invalid size for ${name}.`)
    const bytes = new Uint8Array(stat.size)
    for (let at = 0; at < bytes.length;) {
      const n = readSync(fd, bytes, at, bytes.length - at, null)
      if (!n) throw new Error(`${name} changed during verification.`)
      at += n
    }
    if (fstatSync(fd).size !== bytes.length) throw new Error(`${name} changed during verification.`)
    return bytes
  } finally {
    closeSync(fd)
  }
}

function pack(dir: string, url: string, sha256: string) {
  const name = url.slice(0, -3)
  const raw = read(dir, name, 128 * MiB)
  if (digest(raw) !== sha256) throw new Error(`SHA-256 differs for ${name}.`)
  const bytes = gzipSync(raw, { level: 9, maxOutputLength: 64 * MiB })
  return {
    bytes,
    info: {
      url,
      encoding: 'gzip',
      bytes: raw.length,
      sha256,
      gzBytes: bytes.length,
      gzSha256: digest(bytes),
    },
  }
}

function prepare(dir: string, id: string, compilerPin: string, rootPin: string) {
  const rustc = pack(dir, rustFiles[1], compilerPin)
  const sysroot = pack(dir, rustFiles[2], rootPin)
  const manifest = canonicalData({
    id,
    host: 'wasm32-wasip1-threads',
    targets: ['wasm32-wasip1'],
    artifacts: { rustc: rustc.info, sysroot: sysroot.info },
  })
  return { pin: digest(manifest), bytes: [manifest, rustc.bytes, sysroot.bytes] }
}

function existing(dir: string, expected: string) {
  const manifest = read(dir, rustFiles[0], 65536)
  const { artifacts } = readToolchainManifest(manifest, expected)
  return {
    pin: expected,
    bytes: [
      manifest,
      read(dir, rustFiles[1], artifacts.rustc.gzBytes),
      read(dir, rustFiles[2], artifacts.sysroot.gzBytes),
    ],
  }
}

function stage(out: string, bytes: Uint8Array[]) {
  // Reserve a fresh directory exclusively and write the manifest last.
  mkdirSync(out, { mode: 0o700 })
  const created: string[] = []
  try {
    for (const i of [1, 2, 0]) {
      const path = join(out, rustFiles[i])
      const fd = openSync(path, 'wx', 0o600)
      created.push(path)
      try {
        writeFileSync(fd, bytes[i])
      } finally {
        closeSync(fd)
      }
    }
  } catch (error) {
    for (const path of created.reverse()) unlinkSync(path)
    rmdirSync(out)
    throw error
  }
}

export async function provisionToolchain([command, ...args]: string[]) {
  if (command !== 'prepare' && command !== 'verify') throw new Error(usage)
  const { values, positionals, tokens } = parseArgs({
    args,
    allowPositionals: true,
    tokens: true,
    options: {
      out: { type: 'string' },
      id: { type: 'string' },
      'rustc-sha256': { type: 'string' },
      'sysroot-sha256': { type: 'string' },
      'manifest-sha256': { type: 'string' },
    },
  })
  const [dir] = positionals
  if (
    positionals.length !== 1 ||
    !dir ||
    values.out === '' ||
    tokens.filter(t => t.kind === 'option').length !== Object.keys(values).length
  )
    throw new Error(usage)
  let input
  if (command === 'prepare') {
    if (!values.id || !values.out || 'manifest-sha256' in values) throw new Error(usage)
    input = prepare(
      dir,
      values.id,
      pin(values['rustc-sha256'], 'rustc.wasm'),
      pin(values['sysroot-sha256'], 'sysroot.tar')
    )
  } else {
    if ('id' in values || 'rustc-sha256' in values || 'sysroot-sha256' in values)
      throw new Error(usage)
    input = existing(dir, pin(values['manifest-sha256'], 'manifest.json'))
  }

  const files = input.bytes.map((data, i) => new File([data], rustFiles[i]))
  const checked = await loadRustToolchain(files, input.pin)
  if (!WebAssembly.validate(await checked.rustc.arrayBuffer()))
    throw new Error('Invalid compiler WebAssembly module.')
  if (values.out) stage(values.out, input.bytes)
  return { id: checked.id, manifestSha256: checked.pin }
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  if (args.length === 1 && args[0] === '--help') console.log(usage)
  else {
    try {
      const result = await provisionToolchain(args)
      console.log(JSON.stringify(result))
      console.error('Local integrity and structure checked only. No release approval granted.')
    } catch (error) {
      console.error(error instanceof Error ? error.message : String(error))
      process.exitCode = 1
    }
  }
}
