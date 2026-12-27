import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, dirname, join, relative, resolve } from 'node:path'
import { BUILDS } from './build_stamp'
import { flagsFor, OPT_FLAGS, OPTIMIZED } from './wasm_opt'

const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

// The shared builds a workflow runs through the reuse-build action, in order.
const uses = (workflow: string) =>
  [
    ...workflow.matchAll(/uses: \.\/\.github\/actions\/reuse-build\n +with:\n +build: (\S+)\n/g),
  ].map(m => m[1])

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
        /wasm-pack build|build: wasm\n|bun run tauri (?!bundle )|apps\/desktop\/scripts\/smoke\.sh/.test(
          job
        )
      )
      expect(builders.length).toBeGreaterThan(0)
      for (const job of builders) expect(job).toContain('install-wasm-tools.sh')
    }
  })

  test('every file a crate includes from outside crates is an input of the wasm build', () => {
    const root = join(import.meta.dir, '..')
    const tracked = (...paths: string[]) =>
      spawnSync('git', ['ls-files', '-z', '--', ...paths], { cwd: root, encoding: 'utf8' })
        .stdout.split('\0')
        .filter(Boolean)
    const inputs = new Set(tracked(...BUILDS.wasm.inputs))
    // Integration tests under a crate's `tests/` never reach a wasm build.
    const included = tracked('crates')
      .filter(file => file.endsWith('.rs') && !/^crates\/[^/]+\/tests\//.test(file))
      .flatMap(file =>
        [...read(file).matchAll(/include_(?:str|bytes)!\(\s*"([^"]+)"/g)].map(m =>
          relative(root, resolve(root, dirname(file), m[1]))
        )
      )
    expect(included.length).toBeGreaterThan(0)
    expect(included.filter(file => !inputs.has(file))).toEqual([])
    expect(BUILDS['wasm-dev'].inputs).toEqual(BUILDS.wasm.inputs)
  })

  test('every WebAssembly package ships the project license', () => {
    const license = read('LICENSE')
    for (const crate of [
      'wasm',
      'picture-wasm',
      'media-strip-wasm',
      'network-wasm',
      'automation-wasm',
      'crypto-wasm',
      'e2ee-wasm',
      'p2p-wasm',
    ])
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
    for (const file of ['Dockerfile', 'package.json']) {
      const lines = read(file)
        .split('\n')
        .filter(l => l.includes('wasm-pack build'))
      expect(lines.length > 0).toBe(true)
      for (const line of lines) expect(line).toContain('--mode no-install')
    }
    expect(BUILDS.wasm.command).toBe('bun run build:wasm')
    const recipes = read('jfiles/src/build.just')
    expect(recipes).not.toContain('wasm-pack build')
    expect(recipes).toContain('cd {{ROOT}} && {{STAMP}} wasm\n')
    const run = read('jfiles/src/run.just')
    expect(run).not.toContain('wasm-pack build')
    expect(run).toContain('dev: build-wasm-dev')
    expect(run).toContain('"{{just_executable()}}" src build-all')
    const checks = read('.github/workflows/checks.yml')
    expect(checks).not.toContain('wasm-pack build')
    expect(checks).not.toContain('bun run build:wasm')
    expect(uses(checks)).toEqual(['wasm', 'wasm', 'wasm'])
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

  test('wasm-pack runs no wasm-opt, and local setups install the pinned wasm-bindgen', () => {
    for (const crate of [
      'wasm',
      'picture-wasm',
      'media-strip-wasm',
      'network-wasm',
      'automation-wasm',
      'crypto-wasm',
      'e2ee-wasm',
      'p2p-wasm',
    ])
      expect(read(`crates/${crate}/Cargo.toml`)).toContain(
        '[package.metadata.wasm-pack.profile.release]\nwasm-opt = false\n'
      )
    expect(read('jfiles/src/justfile')).toContain('bash scripts/install-wasm-tools.sh')
  })

  test('every module is optimized by the one pinned binaryen, encryption for speed', () => {
    const pkg = JSON.parse(read('package.json'))
    expect(pkg.devDependencies.binaryen).toMatch(/^\d+\.\d+\.\d+$/)
    const script = read('scripts/wasm_opt.ts')
    expect(script).toContain("join(root, 'node_modules', '.bin', 'wasm-opt')")
    expect(script).toContain("['-O3', '--strip-debug', '--strip-producers']")
    expect(script).toContain("['-Oz', '--strip-debug', '--strip-producers']")
    expect(script).toContain('rchat_e2ee_wasm: OPT_FLAGS')
    expect(script).toContain('rchat_crypto_wasm: OPT_FLAGS')
    for (const name of [
      'rchat_wasm',
      'rchat_picture_wasm',
      'rchat_automation_wasm',
      'rchat_media_strip_wasm',
      'rchat_network_wasm',
    ])
      expect(script).toContain(`${name}:`)
    const profiles = read('Cargo.toml')
    for (const crate of [
      'rchat-e2ee',
      'rchat-e2ee-wasm',
      'openmls',
      'openmls_rust_crypto',
      'rchat-crypto',
      'rchat-crypto-wasm',
      'ml-dsa',
      'ml-kem',
      'x-wing',
      'sha3',
      'keccak',
    ])
      expect(profiles).toContain(`[profile.release.package.${crate}]\nopt-level = 3\n`)
  })

  test('every build of the wasm modules builds the crypto module, and it has a JavaScript form', () => {
    const pack =
      'wasm-pack build crates/crypto-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release'
    expect(read('package.json')).toContain(`${pack} && `)
    const image = read('Dockerfile')
    expect(image).toContain(`RUN ${pack}\n`)
    expect(
      image.split('\n').find(line => line.startsWith('RUN bun scripts/wasm_js.ts '))
    ).toContain('/tmp/rchat_crypto_wasm.wasm')
    expect(read('scripts/wasm_dev.ts')).toContain("'crates/crypto-wasm'")
    expect(read('scripts/wasm_js.ts')).toContain("'rchat_crypto_wasm'")
  })

  test('every build of the wasm modules makes the push worker its crypto module', () => {
    const line = read('package.json')
      .split('\n')
      .find(l => l.includes('wasm-pack build crates/wasm '))
    expect(line).toContain('bun scripts/wasm_js.ts && bun scripts/wasm_sw.ts"')
    const image = read('Dockerfile')
    expect(image.indexOf('RUN bun scripts/wasm_sw.ts\n')).toBeGreaterThan(
      image.indexOf('RUN bun scripts/wasm_opt.ts\n')
    )
    expect(read('scripts/build_stamp.ts')).toContain(
      "'bun scripts/wasm_dev.ts && bun scripts/wasm_js.ts --dev && bun scripts/wasm_sw.ts'"
    )
  })

  test('every build of the wasm modules builds the photo details module, and it has a JavaScript form', () => {
    const pack =
      'wasm-pack build crates/media-strip-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release'
    expect(read('package.json')).toContain(`${pack} && `)
    const image = read('Dockerfile')
    expect(image).toContain(`RUN ${pack}\n`)
    expect(
      image.split('\n').find(line => line.startsWith('RUN bun scripts/wasm_js.ts '))
    ).toContain('/tmp/rchat_media_strip_wasm.wasm')
    expect(read('scripts/wasm_dev.ts')).toContain("'crates/media-strip-wasm'")
    expect(read('scripts/wasm_js.ts')).toContain("'rchat_media_strip_wasm'")
  })

  test('every build of the wasm modules builds and optimizes the encryption module', () => {
    const pack =
      'wasm-pack build crates/e2ee-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release'
    const line = read('package.json')
      .split('\n')
      .find(l => l.includes('wasm-pack build crates/wasm '))
    expect(line).toContain(`${pack} && bun scripts/wasm_opt.ts && bun scripts/wasm_js.ts`)
    const image = read('Dockerfile')
    expect(image).toContain(`RUN ${pack}\n`)
    expect(image.indexOf('RUN bun scripts/wasm_opt.ts\n')).toBeGreaterThan(
      image.indexOf('COPY --from=rust-builder /app/apps/web/public/wasm ./apps/web/public/wasm')
    )
    expect(read('scripts/wasm_dev.ts')).toContain("'crates/e2ee-wasm'")
  })

  test('every build of the wasm modules builds and optimizes the P2P module, which has no JavaScript form', () => {
    const pack =
      'wasm-pack build crates/p2p-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --profile p2p-fat --no-opt'
    expect(read('package.json')).toContain(`${pack} && `)
    expect(read('Dockerfile')).toContain(`RUN ${pack}\n`)
    expect(read('Cargo.toml')).toContain(
      '[profile.p2p-fat]\ninherits = "release"\nlto = "fat"\ncodegen-units = 1\n'
    )
    expect(OPTIMIZED.rchat_p2p_wasm).toEqual([
      ...OPT_FLAGS,
      '--reorder-functions',
      '--reorder-locals',
      '--merge-similar-functions',
      '--duplicate-function-elimination',
      '--remove-unused-module-elements',
    ])
    for (const [name, flags] of Object.entries(OPTIMIZED))
      expect(flagsFor(join('/build', `${name}_bg.wasm`))).toEqual(flags)
    expect(flagsFor('unknown.wasm')).toEqual(OPT_FLAGS)
    expect(read('scripts/wasm_dev.ts')).toContain("'crates/p2p-wasm'")
    expect(read('scripts/wasm_js.ts')).not.toContain('rchat_p2p_wasm')
  })
})

describe('builds reused in CI', () => {
  interface Step {
    id?: string
    if?: string
    uses?: string
    run?: string
    with?: Record<string, string>
  }
  const action = Bun.YAML.parse(read('.github/actions/reuse-build/action.yml')) as {
    runs: { steps: Step[] }
  }
  const [stamp, restore, build, save] = action.runs.steps

  test('the action restores by the hash of the inputs, lets the stamp decide, then saves a new build', () => {
    expect(action.runs.steps.map(s => s.uses?.replace(/@.*/, '') ?? 'run')).toEqual([
      'run',
      'actions/cache/restore',
      'run',
      'actions/cache/save',
    ])
    expect(restore.with).toEqual({
      path: '${{ steps.stamp.outputs.paths }}',
      key: 'build-${{ inputs.build }}-${{ steps.stamp.outputs.key }}',
      enableCrossOsArchive: true,
    })
    expect(build.if).toBeUndefined()
    expect(build.run).toBe('bun scripts/build_stamp.ts "$BUILD"')
    expect(save.if).toBe("steps.restore.outputs.cache-hit != 'true'")
    expect(save.with).toEqual({
      path: restore.with?.path ?? '',
      key: '${{ steps.restore.outputs.cache-primary-key }}',
      enableCrossOsArchive: true,
    })
  })

  test('the key and the paths of a shared build reach the cache steps', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-reuse-'))
    try {
      const output = join(dir, 'output')
      const env = { ...process.env, BUILD: 'docs', GITHUB_OUTPUT: output, CARGO_TARGET_DIR: '' }
      const ran = spawnSync('bash', ['-eo', 'pipefail', '-c', stamp.run ?? ''], {
        cwd: join(import.meta.dir, '..'),
        env,
        encoding: 'utf8',
      })
      expect(ran.status).toBe(0)
      expect(readFileSync(output, 'utf8')).toMatch(
        /^key=[0-9a-f]{64}\npaths<<END_OF_PATHS\ndocs\/dist\ntarget\/rchat-stamps\/docs\.json\nEND_OF_PATHS\n$/
      )
      expect(
        spawnSync('bash', ['-eo', 'pipefail', '-c', stamp.run ?? ''], {
          cwd: join(import.meta.dir, '..'),
          env: { ...env, BUILD: 'missing' },
        }).status
      ).not.toBe(0)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }, 60_000)

  test('workflows run the wasm and docs builds only through the action', () => {
    const builds: Record<string, string[]> = {}
    for (const f of readdirSync(join(import.meta.dir, '..', '.github/workflows'))) {
      const text = read(`.github/workflows/${f}`)
      expect(text).not.toMatch(/bun run build:(wasm|docs)|build_stamp\.ts/)
      expect(uses(text).length).toBe(text.split('actions/reuse-build').length - 1)
      for (const name of uses(text)) expect(Object.keys(BUILDS)).toContain(name)
      if (uses(text).length > 0) builds[f] = uses(text)
    }
    expect(builds).toEqual({
      'checks.yml': ['wasm', 'wasm', 'wasm'],
      'ci.yml': ['wasm'],
      'desktop.yml': ['wasm', 'tauri'],
      'docs.yml': ['docs'],
      'mobile.yml': ['wasm', 'tauri', 'wasm', 'tauri'],
    })
    for (const [file, count] of [
      ['desktop.yml', 1],
      ['mobile.yml', 2],
    ] as const) {
      const jobs = read(`.github/workflows/${file}`)
        .split(/\n {2}(?=[\w-]+:\n)/)
        .filter(job => /bun run tauri (?!bundle )/.test(job))
      expect(jobs.length).toBe(count)
      for (const job of jobs) {
        expect(uses(job)).toEqual(['wasm', 'tauri'])
        expect(job.indexOf('actions/reuse-build')).toBeLessThan(job.indexOf('bun run tauri'))
        expect(job.indexOf('install-wasm-tools.sh')).toBeLessThan(
          job.indexOf('actions/reuse-build')
        )
      }
    }
  })
})
