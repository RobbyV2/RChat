import { describe, expect, test } from 'bun:test'
import { writePluginPackage } from '@rchat/plugin/package_writer'
import { parseManifest } from '@rchat/plugin/manifest'
import { GET } from '../../plugin-builder/route'
import { dependencyKey } from '../../../public/plugin-rust/compiler.js'
import { unpackSysroot } from '../../../public/plugin-rust/sysroot.js'
import { compilerWasi } from '../../../public/plugin-rust/wasi.js'
import { digestHex } from '../sha256'
import { planRustBuild, rustSourceArchive } from '../plugins/build/planner'
import { prepareRustPlugin } from '../plugins/build/rust'
import {
  loadRustToolchain,
  readToolchainManifest,
  type RustToolchain,
} from '../plugins/build/toolchain'
import { inspectWasmLimits, validatePluginWasm } from '../plugins/wasm'
import { inspectServices } from '../plugins/package'
import { compareBuild } from '../plugins/build/compare'
import vectors from './fixtures/plugins_vectors.json'
import { archive, inspection, metadata, pluginFiles } from './helpers/plugin_package'

const utf8 = (s: string) => new TextEncoder().encode(s)
const id = 'test-compiler'
test('release comparison covers the canonical manifest and built files only with matching source and builders', () => {
  for (const { local, release, want } of vectors.compares) {
    expect<unknown>(compareBuild(local, release, new Set(vectors.reproducible))).toEqual(want)
  }
})
const library = {
  name: 'words',
  crateName: 'words',
  version: '1.2.3-beta.1',
  edition: '2024',
  manifestDir: 'vendor/words',
  src: 'vendor/words/src/lib.rs',
  crateType: 'lib',
  features: ['std'],
  deps: [],
  buildScript: { cfgs: ['portable'], env: [['WORDS_VERSION', '1']], outDir: 'generated/words' },
}
const plugin = {
  name: 'plugin',
  crateName: 'plugin',
  version: '0.1.0',
  edition: '2024',
  manifestDir: '',
  src: 'src/lib.rs',
  crateType: 'cdylib',
  features: [],
  deps: [{ externName: 'words', crate: 0 }],
}
const plan = {
  format: 'rchat-build-v0',
  toolchain: id,
  target: 'wasm32-wasip1',
  offline: true,
  problems: [],
  profile: { optLevel: 's', panic: 'abort', codegenUnits: 1, strip: 'symbols', lto: 'fat' },
  crates: [library, plugin],
}
const zip = (overrides: Record<string, unknown> = {}, extra: Record<string, string> = {}) =>
  writePluginPackage(
    Object.entries({
      'rchat-build.json': JSON.stringify({ ...plan, ...overrides }),
      'src/lib.rs': 'pub fn main() {}',
      'vendor/words/src/lib.rs': 'pub fn word() {}',
      'generated/words/version.txt': '1',
      ...extra,
    }).map(([name, source]) => ({ name, body: utf8(source) }))
  )

describe('Rust browser planner', () => {
  test('derives a fixed command per crate and binds the exact source archive', async () => {
    const bytes = zip()
    const { commands, sourceHash } = await planRustBuild(bytes, id, digestHex(bytes))
    expect(sourceHash).toBe(digestHex(bytes))
    expect(commands).toHaveLength(2)
    expect(commands[0].args).toContain('embed-bitcode=yes')
    expect(commands[0].args).toContain('feature="std"')
    expect(commands[0].args).toContain('portable')
    expect(commands[0].env).toContain('OUT_DIR=/plugin/generated/words')
    expect(commands[0].env).toContain('CARGO_PKG_VERSION_PRE=beta.1')
    expect(commands[0].env).toContain('WORDS_VERSION=1')
    expect(commands[1].args).toContain('words=/out/libwords.rlib')
    expect(commands[1].args).toContain('link-arg=--max-memory=67108864')
    expect(commands[1].args).toContain('lto=fat')
    expect(commands[1].output).toBe('/out/plugin.wasm')
    await expect(planRustBuild(bytes, id, '0'.repeat(64))).rejects.toThrow('differs')
    await expect(planRustBuild(bytes, 'other')).rejects.toThrow('needs toolchain')
    const single = await planRustBuild(rustSourceArchive('#![no_std]', id), id)
    expect(single.commands).toHaveLength(1)
    expect(single.files.get('src/lib.rs')).toEqual(utf8('#![no_std]'))
  })
  test('refuses plans with arbitrary flags, unsupported code or undeclared inputs', async () => {
    for (const change of [
      { extra: ['--help'] },
      { offline: false },
      { target: 'wasm32-wasip1-threads' },
      { problems: ['uses proc macros'] },
      { profile: { ...plan.profile, linker: 'native' } },
      { crates: [] },
      { crates: Array(301).fill(library) },
      ...[
        { src: '../words.rs' },
        { src: 'src/lib.rs' },
        { crateType: 'proc-macro' },
        { links: 'native' },
        { deps: [{ externName: 'words', crate: 1 }] },
        { features: ['--cfg=bad'] },
        { buildScript: { ...library.buildScript, env: [['RUSTFLAGS', '--help']] } },
        { buildScript: { ...library.buildScript, outDir: 'vendor/words' } },
      ].map(patch => ({ crates: [{ ...library, ...patch }, plugin] })),
    ])
      await expect(planRustBuild(zip(change), id)).rejects.toThrow()
    for (const path of [
      'plugin.wasm',
      'vendor/cache.rlib',
      'lib.o',
      '/tmp/data',
      'src/../foo',
      'src/LIB.rs',
    ])
      await expect(planRustBuild(zip({}, { [path]: 'binary' }), id)).rejects.toThrow()
    await expect(planRustBuild(rustSourceArchive('  ', id), id)).rejects.toThrow()
    await expect(planRustBuild(archive([['src/lib.rs', utf8('x')]]), id)).rejects.toThrow(
      'no rchat-build.json'
    )
    await expect(prepareRustPlugin('pub fn foo() {}', { id } as RustToolchain)).rejects.toThrow(
      'verified'
    )
  })
  test('the dependency key covers actual bytes, path, environment, compiler and dependencies', async () => {
    const { commands } = await planRustBuild(zip(), id)
    const inputs = new Map([['/plugin/vendor/words/src/lib.rs', utf8('A')]])
    const key = await dependencyKey(id, commands[0], inputs)
    expect(await dependencyKey('other', commands[0], inputs)).not.toBe(key)
    expect(await dependencyKey(id, { ...commands[0], env: [] }, inputs)).not.toBe(key)
    inputs.set('/plugin/vendor/words/src/lib.rs', utf8('B'))
    expect(await dependencyKey(id, commands[0], inputs)).not.toBe(key)
    inputs.set('/plugin/vendor/words/src/lib.rs', utf8('A'))
    inputs.set('/out/libother.rlib', utf8('C'))
    expect(await dependencyKey(id, commands[0], inputs)).not.toBe(key)
  })
})

const fakeArtifact = (url: string) => ({
  url,
  encoding: 'gzip',
  bytes: 8,
  sha256: '0'.repeat(64),
  gzBytes: 8,
  gzSha256: '0'.repeat(64),
})
const manifest = {
  id,
  host: 'wasm32-wasip1-threads',
  targets: ['wasm32-wasip1'],
  artifacts: { rustc: fakeArtifact('rustc.wasm.gz'), sysroot: fakeArtifact('sysroot.tar.gz') },
}
const raw = utf8(JSON.stringify(manifest))
describe('Rust compiler isolation', () => {
  test('a plan cannot authorize a toolchain, select an external URL or bypass size and digest checks', async () => {
    expect(() => readToolchainManifest(raw)).toThrow('No accepted')
    expect(() => readToolchainManifest(raw, '1'.repeat(64))).toThrow('hash differs')
    expect(readToolchainManifest(raw, digestHex(raw))).toMatchObject({
      id,
      developer: true,
      reproducible: false,
    })
    for (const override of [
      { url: 'https://example.org/compiler' },
      { bytes: 2 ** 30 },
      { gzBytes: 0 },
    ]) {
      const input = utf8(
        JSON.stringify({
          ...manifest,
          artifacts: { ...manifest.artifacts, rustc: { ...manifest.artifacts.rustc, ...override } },
        })
      )
      expect(() => readToolchainManifest(input, digestHex(input))).toThrow('Invalid')
    }
    const files = [
      new File([raw], 'manifest.json'),
      new File([new Uint8Array(8)], 'rustc.wasm.gz'),
      new File([], 'sysroot.tar.gz'),
    ]
    await expect(loadRustToolchain(files, digestHex(raw))).rejects.toThrow(
      'Compressed toolchain hash'
    )
  })
  test('the isolated builder owns its headers and does not import app state', async () => {
    const response = GET()
    expect(response.headers.get('cross-origin-opener-policy')).toBe('same-origin')
    expect(response.headers.get('cross-origin-embedder-policy')).toBe('require-corp')
    expect(response.headers.get('content-security-policy')).toContain("default-src 'none'")
    expect(await response.text()).not.toContain('/_next')
  })
  test('the virtual filesystem cannot open host paths or mutate source files', () => {
    const memory = new WebAssembly.Memory({ initial: 1, maximum: 1 })
    const buf = new Uint8Array(memory.buffer)
    const { calls } = compilerWasi(memory, new Map([['/plugin/src/lib.rs', utf8('source')]]), {
      args: ['rustc'],
      env: [],
    })
    const open = (path: string, flags: number) => {
      const name = utf8(path)
      buf.set(name, 0)
      return calls.path_open(3, 0, 0, name.length, flags, 0n, 0n, 0, 64)
    }
    expect(open('/etc/passwd', 0)).not.toBe(0)
    expect(() => open('../outside', 0)).toThrow('Invalid')
    expect(open('plugin/src/lib.rs', 8)).not.toBe(0)
    expect(open('plugin/src/lib.rs', 0)).toBe(0)
    expect(open('out/test.wasm', 1)).toBe(0)
    const fd = new DataView(memory.buffer).getUint32(64, true)
    expect(() => calls.fd_filestat_set_size(fd, 2n ** 32n)).toThrow('64 MiB')
    expect(() => unpackSysroot(new Uint8Array(1024))).toThrow('Invalid Rust sysroot')
  })
  test('WebAssembly inspection refuses shared, imported, unbounded and oversized plugin memory', async () => {
    const header = [0, 97, 115, 109, 1, 0, 0, 0]
    const section = (data: number[]) => new Uint8Array([...header, 5, data.length, ...data])
    for (const data of [
      [1, 3, 1, 2],
      [1, 0, 1],
      [1, 1, 1, 129, 8],
      [1, 1, 1, 128],
    ]) {
      expect(() => inspectWasmLimits(section(data), 'plugin')).toThrow('Unsupported')
    }
    const own = section([1, 1, 1, 2])
    expect(inspectWasmLimits(own, 'plugin')).toBe(1)
    await expect(validatePluginWasm(own)).rejects.toThrow('ABI')
    const imported = new Uint8Array([
      ...header,
      2,
      16,
      1,
      3,
      ...utf8('env'),
      6,
      ...utf8('memory'),
      2,
      3,
      1,
      128,
      32,
    ])
    expect(() => inspectWasmLimits(imported, 'plugin')).toThrow()
  })
  test('the manifest and inspector agree on the ABI and the executable file set', async () => {
    const wasm = utf8('invalid wasm')
    const body = {
      ...metadata,
      abi: 'rchat-1',
      parts: { ...metadata.parts, wasm: 'plugin.wasm' },
      files: { ...metadata.files, 'plugin.wasm': digestHex(wasm) },
    }
    expect(parseManifest(body).parts.wasm).toBe('plugin.wasm')
    for (const patch of [{ abi: undefined }, { parts: metadata.parts }, { files: metadata.files }])
      expect(() => parseManifest({ ...body, ...patch })).toThrow()
    await expect(inspectServices(archive(pluginFiles(body)), inspection)).rejects.toThrow()
    await expect(
      inspectServices(archive([...pluginFiles(body), ['plugin.wasm', wasm]]), inspection)
    ).rejects.toThrow('WebAssembly')
  })
})
