import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'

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

  test('every WebAssembly package ships the project license', () => {
    const license = read('LICENSE')
    for (const crate of ['wasm', 'picture-wasm', 'automation-wasm'])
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

  test('release downloads keep the checksum on fallback and source builds pin the version', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-wasm-tools-'))
    const script = join(import.meta.dir, 'install-wasm-tools.sh')
    const env = { ...process.env, PATH: `${dir}${delimiter}${process.env.PATH}`, CARGO_HOME: dir }
    const tool = (name: string, body: string) =>
      writeFileSync(join(dir, name), `#!/bin/sh\nset -eu\n${body}\n`, { mode: 0o755 })
    try {
      tool('rustc', "echo 'host: powerpc64le-unknown-linux-gnu'")
      tool('cargo', 'echo "$@" >> "$CARGO_HOME/installs"')
      const run = () => spawnSync('sh', [script], { env, encoding: 'utf8' })
      expect(run().status).toBe(0)
      const pack = read('scripts/install-wasm-tools.sh').match(/^pack_version=(.+)$/m)?.[1]
      const installs = readFileSync(join(dir, 'installs'), 'utf8').trim().split('\n')
      expect(installs).toEqual([
        `install wasm-pack --version ${pack} --locked --force --root ${dir}`,
        `install wasm-bindgen-cli --version ${bindgen} --locked --force --root ${dir}`,
      ])

      tool('rustc', "echo 'host: x86_64-unknown-linux-gnu'")
      tool(
        'curl',
        `for url do :; done
echo "$url" >> "$CARGO_HOME/requests"
case "$url" in https://github.com/*) exit 22 ;; esac
while [ "$1" != -o ]; do shift; done
printf damaged > "$2"`
      )
      expect(run().status).not.toBe(0)
      const requests = readFileSync(join(dir, 'requests'), 'utf8')
        .trim()
        .split('\n')
        .map(url => new URL(url))
      expect(requests.map(url => url.origin + url.pathname)).toEqual([
        `https://github.com/wasm-bindgen/wasm-pack/releases/download/v${pack}/wasm-pack-v${pack}-x86_64-unknown-linux-musl.tar.gz`,
        expect.stringMatching(
          /^https:\/\/api\.github\.com\/repos\/wasm-bindgen\/wasm-pack\/releases\/assets\/\d+$/
        ),
      ])
      const firstRequest = requests[0].searchParams.get('request')
      expect(firstRequest).toMatch(/^\d+-[A-Za-z0-9]+$/)
      expect(requests[1].searchParams.get('request')).toBe(firstRequest)
      expect(run().status).not.toBe(0)
      const retried = new URL(readFileSync(join(dir, 'requests'), 'utf8').trim().split('\n')[2])
      expect(retried.searchParams.get('request')).not.toBe(firstRequest)

      tool('curl', 'while [ "$1" != -o ]; do shift; done\nprintf damaged > "$2"')
      expect(run().status).not.toBe(0)
      expect(readFileSync(join(dir, 'installs'), 'utf8').trim().split('\n')).toEqual(installs)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('no build runs wasm-opt, and local setups install the pinned wasm-bindgen', () => {
    expect(read('crates/wasm/Cargo.toml')).toContain(
      '[package.metadata.wasm-pack.profile.release]\nwasm-opt = false\n'
    )
    expect(read('jfiles/src/justfile')).toContain('bash scripts/install-wasm-tools.sh')
  })
})
