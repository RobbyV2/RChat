import { describe, expect, test } from 'bun:test'
import { gzipSync } from 'node:zlib'
import { moduleBytes } from '../../../../../scripts/fixtures/plugin_module'
import { compilerPin, rootPin, tar, wasm } from '../../../../../scripts/fixtures/rust_toolchain'
import { readArchive } from '../packages/archive'
import { prepareRustPlugin } from '../plugins/build/rust'
import { installRustToolchain, loadRustToolchain } from '../plugins/build/toolchain'
import { pluginPackageLimits } from '../plugins/package'
import { digestHex } from '../sha256'
import { id, zip } from './helpers/rust_sources'
import { own } from './helpers/fixture'
import { compareBuild, validateToolchainManifest } from '../rustbuild/manifest'
import { rustcCommand, sourceHash, validateBuildPlan } from '../rustbuild/planner'

const plan = {
  version: 1,
  toolchain: 'rchat-rust-1.99.0-r1',
  root: 'src',
  crates: [
    { name: 'dep', root: 'vendor/dep.rs', crateType: 'rlib' },
    {
      name: 'plugin',
      root: 'src/lib.rs',
      crateType: 'cdylib',
      dependencies: [{ crate: 'dep', extern: 'dep', rlib: 'target/dep.rlib' }],
    },
  ],
}

function fixtureToolchain() {
  const files: File[] = []
  const packed = (url: string, raw: Uint8Array, sha256: string) => {
    const gz = gzipSync(raw)
    files.push(new File([gz], url))
    return {
      url,
      encoding: 'gzip',
      bytes: raw.length,
      sha256,
      gzBytes: gz.length,
      gzSha256: digestHex(gz),
    }
  }
  const manifest = new TextEncoder().encode(
    JSON.stringify({
      id,
      host: 'wasm32-wasip1-threads',
      targets: ['wasm32-wasip1'],
      artifacts: {
        rustc: packed('rustc.wasm.gz', wasm, compilerPin),
        sysroot: packed('sysroot.tar.gz', tar, rootPin),
      },
    })
  )
  files.push(new File([manifest], 'manifest.json'))
  return loadRustToolchain(files, digestHex(manifest))
}

function browserApi(key: 'window' | 'navigator', value: unknown) {
  own(Object.getOwnPropertyDescriptor(globalThis, key), previous => {
    if (previous) Object.defineProperty(globalThis, key, previous)
    else Reflect.deleteProperty(globalThis, key)
  })
  Object.defineProperty(globalThis, key, { configurable: true, value })
}

describe('Rust source build planning', () => {
  test('validates plans and creates deterministic rustc commands', () => {
    const checked = validateBuildPlan(plan)
    const command = rustcCommand(checked, checked.crates[1])
    expect(command.args).toEqual([
      'src/lib.rs',
      '--target',
      'wasm32-wasip1',
      '--crate-name',
      'plugin',
      '--crate-type',
      'cdylib',
      '-C',
      'opt-level=s',
      '-C',
      'codegen-units=1',
      '-C',
      'strip=symbols',
      '-C',
      'panic=abort',
      '-C',
      'lto=fat',
      '--remap-path-prefix',
      '/plugin=/plugin',
      '--extern',
      'dep=target/dep.rlib',
    ])
    expect(
      sourceHash(new Map([['src/lib.rs', new TextEncoder().encode('fn main() {}')]]))
    ).toHaveLength(64)
  })

  test('runs crates in plan order and returns the cdylib', async () => {
    const project = await prepareRustPlugin(zip(), await fixtureToolchain())
    const output = moduleBytes(65)
    const received: string[][] = []
    const progress: string[] = []
    const browser = Object.assign(new EventTarget(), {
      open(path: string) {
        const tab = own(new BroadcastChannel('rchat-rust-' + path.split('#')[1]), channel =>
          channel.close()
        )
        tab.onmessage = ({ data }) => {
          if (data.type !== 'compile') return
          for (const [index, command] of data.commands.entries()) {
            received.push(command.args)
            tab.postMessage({ type: 'progress', index })
          }
          const rlib = new Uint8Array([1])
          tab.postMessage({
            type: 'done',
            wasm: output,
            cached: [[digestHex(rlib), new Blob([rlib]), digestHex(rlib)]],
          })
        }
        tab.postMessage({ type: 'ready' })
      },
    })
    browserApi('window', browser)
    const result = await project.build(
      { id: 'orchard', name: 'Orchard', version: '1.0.0' },
      new AbortController().signal,
      label => progress.push(label)
    )
    expect(received.map(args => args[5])).toEqual([
      '/plugin/vendor/words/src/lib.rs',
      '/plugin/src/lib.rs',
    ])
    expect(received[1]).toContain('words=/out/libwords.rlib')
    expect(progress.slice(-2)).toEqual(['Compiling words (1/2)', 'Compiling plugin (2/2)'])
    expect(result.wasm).toEqual(output)
    expect(result.wasmHash).toBe(digestHex(output))
    expect((await readArchive(result.package, pluginPackageLimits)).get('plugin.wasm')).toEqual(
      output
    )
  })
})

test('a storage read failure cannot remove an installed toolchain', async () => {
  const error = new Error('Temporary storage failure')
  let removed = false
  browserApi('navigator', {
    locks: { request: (_slot: string, _options: unknown, f: () => Promise<void>) => f() },
    storage: {
      estimate: async () => ({}),
      getDirectory: async () => ({
        getDirectoryHandle: async () => {
          throw error
        },
        removeEntry: async () => {
          removed = true
        },
      }),
    },
  })
  await expect(
    installRustToolchain(await fixtureToolchain(), new AbortController().signal)
  ).rejects.toThrow(error)
  expect(removed).toBe(false)
})

test('compares reproducible builds by manifest and file hashes', () => {
  const base = {
    toolchain: 'rchat-rust-1.99.0-r1',
    esbuild: null,
    manifest: 'm1',
    files: { 'plugin.wasm': 'w1' },
    sourceHash: 's1',
  }
  expect(compareBuild(base, base, ['rchat-rust-1.99.0-r1'])).toEqual({ kind: 'matches' })
  expect(
    compareBuild({ ...base, files: { 'plugin.wasm': 'w2' } }, base, ['rchat-rust-1.99.0-r1'])
  ).toEqual({ kind: 'differs', files: ['plugin.wasm'] })
  expect(compareBuild(base, base, [])).toEqual({ kind: 'cant-compare', why: 'not-reproducible' })
})

test('validates toolchain manifests', () => {
  const manifest = validateToolchainManifest({
    id: 'rchat-rust-1.99.0-r1',
    rust: '1.99.0',
    target: 'wasm32-wasip1',
    archive: 'rustc.wasm.br',
    size: 10,
    files: { 'rustc.wasm.br': 'a'.repeat(64) },
  })
  expect(manifest.id).toBe('rchat-rust-1.99.0-r1')
  expect(() => validateToolchainManifest({ ...manifest, id: 'bad' })).toThrow()
})
