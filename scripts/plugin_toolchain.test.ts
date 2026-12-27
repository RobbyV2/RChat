import { afterEach, beforeEach, expect, test } from 'bun:test'
import { createHash } from 'node:crypto'
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  symlinkSync,
  truncateSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { provisionToolchain } from './plugin_toolchain'

// Inert declarations only. Both exports alias an import. There is no code section.
const word = (s: string) => [s.length, ...Buffer.from(s)]
const section = (type: number, body: number[]) => [type, body.length, ...body]
const wasm = Buffer.from([
  0,
  97,
  115,
  109,
  1,
  0,
  0,
  0,
  ...section(1, [1, 96, 0, 0]),
  ...section(2, [
    2,
    ...word('env'),
    ...word('memory'),
    2,
    3,
    1,
    128,
    32,
    ...word('wasi'),
    ...word('thread-spawn'),
    0,
    0,
  ]),
  ...section(7, [2, ...word('_start'), 0, 0, ...word('wasi_thread_start'), 0, 0]),
])

// Two ustar records with empty ar headers, no library members.
const tar = Buffer.alloc(3072)
for (const [i, name] of ['core', 'std'].entries()) {
  const header = tar.subarray(i * 1024, i * 1024 + 512)
  header.write(`lib/rustlib/wasm32-wasip1/lib/lib${name}-abcd.rlib`)
  header.write('00000000010', 124)
  header.fill(32, 148, 156)
  header[156] = 48
  header.write('ustar', 257)
  const sum = header.reduce((s, b) => s + b, 0)
  header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148)
  tar.write('!<arch>\n', i * 1024 + 512)
}

// Pins for these test vectors are fixed outside the supplied directories.
const compilerPin = 'f597886a9d52d0463b04ac2d44cb96a331db264432ca9d998597b136ff6d12d4'
const rootPin = '4148512b98de19390a530149ec1d5ddd6457943f3bb95f8e72ef524af14ce5be'
const pins = ['--rustc-sha256', compilerPin, '--sysroot-sha256', rootPin]
const sha256 = (data: Uint8Array) => createHash('sha256').update(data).digest('hex')
let dir: string
let bundle: string
let out: string
const prepare = (...args: string[]) =>
  provisionToolchain(['prepare', dir, '--id', 'fixture', '--out', bundle, ...args])
const verify = (...args: string[]) => provisionToolchain(['verify', bundle, ...args])

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'rchat-plugin-toolchain-'))
  bundle = join(dir, 'bundle')
  out = join(dir, 'copy')
  writeFileSync(join(dir, 'rustc.wasm'), wasm)
  writeFileSync(join(dir, 'sysroot.tar'), tar)
})
afterEach(() => rmSync(dir, { recursive: true, force: true }))

test('prepare needs both independent raw digests and never trusts adjacent checksums', async () => {
  writeFileSync(join(dir, 'rustc.wasm.sha256'), compilerPin)
  writeFileSync(join(dir, 'sysroot.tar.sha256'), rootPin)
  for (const args of [[], pins.slice(0, 2), pins.slice(2), [...pins.slice(0, 3), 'auto']])
    await expect(prepare(...args)).rejects.toThrow('independent')
  await expect(prepare(...pins.slice(0, 3), compilerPin)).rejects.toThrow('differs for sysroot.tar')
  await expect(prepare('--rustc-sha256', rootPin, ...pins.slice(2))).rejects.toThrow(
    'differs for rustc.wasm'
  )
  expect(existsSync(bundle)).toBe(false)
})

test('verify requires a separate manifest pin and stages exactly the checked browser files', async () => {
  // Retain the original operator result separately before handing off the directory.
  const result = await prepare(...pins)
  const expected = result.manifestSha256
  expect(result.id).toBe('fixture')
  expect(expected).toBe(sha256(readFileSync(join(bundle, 'manifest.json'))))
  writeFileSync(join(bundle, 'manifest.json.sha256'), expected)
  await expect(verify('--out', out)).rejects.toThrow('independent')
  await expect(verify('--manifest-sha256', rootPin, '--out', out)).rejects.toThrow('hash differs')
  await expect(verify('--manifest-sha256', 'self')).rejects.toThrow('independent')
  expect(existsSync(out)).toBe(false)

  const args = ['--manifest-sha256', expected]
  expect(await verify(...args)).toEqual(result)
  expect(existsSync(out)).toBe(false)
  expect(await verify(...args, '--out', out)).toEqual(result)
  expect(readdirSync(out).sort()).toEqual(['manifest.json', 'rustc.wasm.gz', 'sysroot.tar.gz'])
  for (const name of readdirSync(out))
    expect(readFileSync(join(out, name))).toEqual(readFileSync(join(bundle, name)))
  writeFileSync(join(out, 'manifest.json'), 'keep')
  await expect(verify(...args, '--out', out)).rejects.toThrow('EEXIST')
  expect(readFileSync(join(out, 'manifest.json'), 'utf8')).toBe('keep')
})

test('conflicting pins and a pinned manifest with a nonlocal filename are refused', async () => {
  await expect(prepare(...pins, '--rustc-sha256', compilerPin)).rejects.toThrow()
  await expect(prepare(...pins, '--manifest-sha256', rootPin)).rejects.toThrow()
  expect(existsSync(bundle)).toBe(false)
  const { manifestSha256 } = await prepare(...pins)
  await expect(verify('--manifest-sha256', manifestSha256, ...pins)).rejects.toThrow()
  const path = join(bundle, 'manifest.json')
  const bad = Buffer.from(readFileSync(path, 'utf8').replace('rustc.wasm.gz', '../rustc.wasm.gz'))
  writeFileSync(path, bad)
  rmSync(join(bundle, 'rustc.wasm.gz'))
  await expect(verify('--manifest-sha256', sha256(bad), '--out', out)).rejects.toThrow(
    'Invalid Rust toolchain manifest'
  )
  expect(existsSync(out)).toBe(false)
})

test('tampering is rejected before staging, even with valid file lengths', async () => {
  const { manifestSha256 } = await prepare(...pins)
  for (const name of ['manifest.json', 'rustc.wasm.gz', 'sysroot.tar.gz']) {
    const path = join(bundle, name)
    const original = readFileSync(path)
    const changed = Buffer.from(original)
    changed[0] ^= 1
    writeFileSync(path, changed)
    await expect(verify('--manifest-sha256', manifestSha256, '--out', out)).rejects.toThrow(
      'hash differs'
    )
    expect(existsSync(out)).toBe(false)
    writeFileSync(path, original)
  }
})

test('correct digests cannot bypass raw hash, browser resource or sysroot checks', async () => {
  const invalid = Buffer.from('invalid')
  writeFileSync(join(dir, 'rustc.wasm'), invalid)
  await expect(prepare('--rustc-sha256', sha256(invalid), ...pins.slice(2))).rejects.toThrow(
    'WebAssembly'
  )
  // The names and memory declarations alone do not make a valid module.
  const malformed = Buffer.concat([wasm, Buffer.from(section(1, [0]))])
  writeFileSync(join(dir, 'rustc.wasm'), malformed)
  await expect(prepare('--rustc-sha256', sha256(malformed), ...pins.slice(2))).rejects.toThrow(
    'Invalid compiler WebAssembly'
  )
  writeFileSync(join(dir, 'rustc.wasm'), wasm)
  writeFileSync(join(dir, 'sysroot.tar'), invalid)
  await expect(prepare(...pins.slice(0, 3), sha256(invalid))).rejects.toThrow('sysroot archive')
  expect(existsSync(bundle)).toBe(false)

  writeFileSync(join(dir, 'sysroot.tar'), tar)
  await prepare(...pins)
  const path = join(bundle, 'manifest.json')
  const bad = Buffer.from(readFileSync(path, 'utf8').replace(rootPin, compilerPin))
  writeFileSync(path, bad)
  await expect(verify('--manifest-sha256', sha256(bad), '--out', out)).rejects.toThrow(
    'Unpacked toolchain hash differs'
  )
  expect(existsSync(out)).toBe(false)
})

test('refuses symlinks and oversized files before loading their contents', async () => {
  const path = join(dir, 'rustc.wasm')
  renameSync(path, path + '.saved')
  symlinkSync(path + '.saved', path)
  await expect(prepare(...pins)).rejects.toThrow('regular file')
  rmSync(path)
  renameSync(path + '.saved', path)
  truncateSync(path, 128 * 1024 * 1024 + 1)
  await expect(prepare(...pins)).rejects.toThrow('Invalid size')
  expect(existsSync(bundle)).toBe(false)
})
