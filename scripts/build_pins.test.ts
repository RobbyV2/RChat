import { describe, expect, test } from 'bun:test'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

const bindgen = /name = "wasm-bindgen"\nversion = "([^"]+)"/.exec(read('Cargo.lock'))?.[1]
const builds = [
  'Dockerfile',
  '.github/workflows/checks.yml',
  '.github/workflows/ci.yml',
  '.github/workflows/desktop.yml',
  '.github/workflows/mobile.yml',
]

describe('wasm builds', () => {
  test('every wasm builder installs the same pinned tools', () => {
    expect(bindgen).toBeDefined()
    const installer = read('scripts/install-wasm-tools.sh')
    expect(installer).toContain(`bindgen_version=${bindgen}\n`)
    expect(installer).toContain('sha256sum -c -')
    expect(installer).toContain('install_archive wasm-pack "v$pack_version"')
    expect(installer).toContain('install_archive wasm-bindgen "$bindgen_version"')
    for (const file of builds) {
      const text = read(file)
      const jobs = file === 'Dockerfile' ? [text] : text.split(/\n {2}(?=[\w-]+:\n)/)
      const builders = jobs.filter(job =>
        /wasm-pack build|bun run build:wasm|bun run tauri |apps\/desktop\/scripts\/smoke\.sh/.test(
          job
        )
      )
      expect(builders.length).toBeGreaterThan(0)
      for (const job of builders) expect(job).toContain('install-wasm-tools.sh')
    }
  })

  test('both WebAssembly packages ship the project license', () => {
    const license = read('LICENSE')
    for (const crate of ['wasm', 'picture-wasm'])
      expect(read(`crates/${crate}/LICENSE`)).toBe(license)
  })

  test('jobs on a matrix runner key their caches by that runner', () => {
    for (const f of readdirSync(join(import.meta.dir, '..', '.github/workflows'))) {
      const text = read(`.github/workflows/${f}`)
      if (text.includes('runs-on: ${{ matrix.runner }}'))
        expect(text).not.toMatch(/key: [\w-]+-\$\{\{ runner\.os \}\}/)
    }
  })

  // package.json's build:wasm is what Tauri's beforeBuildCommand runs for the desktop and mobile apps.
  test('wasm-pack never downloads tools in the image, checks or app builds', () => {
    for (const file of ['Dockerfile', 'package.json', 'jfiles/src/build.just']) {
      const lines = read(file)
        .split('\n')
        .filter(l => l.includes('wasm-pack build'))
      expect(lines.length > 0).toBe(true)
      for (const line of lines) expect(line).toContain('--mode no-install')
    }
    const run = read('jfiles/src/run.just')
    expect(run).not.toContain('wasm-pack build')
    expect(run).toContain('dev: build-wasm-dev')
    expect(run).toContain('"{{just_executable()}}" src build-all')
    const checks = read('.github/workflows/checks.yml')
    expect(checks).not.toContain('wasm-pack build')
    expect(checks.split('bun run build:wasm').length - 1).toBe(2)
  })

  test('source installs replace any stale tool with its locked version', () => {
    const installs = read('scripts/install-wasm-tools.sh')
      .split('\n')
      .filter(line => line.includes('cargo install '))
    expect(installs.length).toBe(2)
    for (const line of installs) expect(line).toContain('--locked --force')
  })

  test('no build runs wasm-opt, and local setups install the pinned wasm-bindgen', () => {
    expect(read('crates/wasm/Cargo.toml')).toContain(
      '[package.metadata.wasm-pack.profile.release]\nwasm-opt = false\n'
    )
    expect(read('jfiles/src/justfile')).toContain('bash scripts/install-wasm-tools.sh')
  })
})
