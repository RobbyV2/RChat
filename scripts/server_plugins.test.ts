import { afterEach, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import {
  appendFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { execute } from './server_plugins'
import { generated, inspect, lockfile, manifest, validateId } from './server_plugins_source'

const scratch: string[] = []
afterEach(() => {
  for (const dir of scratch.splice(0)) rmSync(dir, { recursive: true, force: true })
})
const repo = join(import.meta.dir, '..')
const read = (file: string) => readFileSync(file, 'utf8')
const noCargo = () => {
  throw new Error('Unexpected Cargo invocation')
}

function checkout() {
  const root = mkdtempSync(join(tmpdir(), 'rchat-plugin-kit-'))
  scratch.push(root)
  const path = (file: string) => join(root, file)
  const write = (file: string, content: string) => writeFileSync(path(file), content)
  const replace = (file: string, from: string, to: string) => {
    const text = read(path(file))
    expect(text).toContain(from)
    write(file, text.replace(from, to))
  }
  for (const folder of ['templates/server-plugin', 'crates/server-api']) {
    cpSync(join(repo, folder), path(folder), {
      recursive: true,
      filter: file => !file.endsWith('/target') && !file.endsWith('/Cargo.lock'),
    })
  }
  mkdirSync(path('apps/server'), { recursive: true })
  write('apps/server/Cargo.toml', '[package]\nname="rchat-server"\nversion="0.9.8"\n')
  write(
    'Cargo.toml',
    '[workspace]\nmembers=["crates/server-api"]\n[workspace.package]\nedition="2024"\n[profile.release]\nlto="thin"\n'
  )
  write('Cargo.lock', 'version = 4\n[[package]]\nname="kit-fixture"\nversion="1.0.0"\n')
  const add = (name = 'quiet-channels') => execute(root, ['new', name], noCargo)
  return { root, path, write, replace, add }
}
const plugin = 'plugins/local/quiet-channels'
const cargo = plugin + '/Cargo.toml'
const lib = plugin + '/src/lib.rs'

test('operator files and generated launchers stay out of upstream source control and images', () => {
  const paths = ['server-plugins.toml', 'server-plugins.lock', 'plugins/local/']
  expect(generated).toStartWith('plugins/local/')
  expect(generated.split('/')).not.toContain('.build')
  const rules = read(join(repo, '.gitignore')).split(/\r?\n/)
  const image = read(join(repo, '.dockerignore')).split(/\r?\n/)
  for (const file of paths) {
    expect(rules).toContain('/' + file)
    expect(image).toContain(file)
  }
  if (existsSync(join(repo, '.git'))) {
    const tracked = spawnSync('git', ['ls-files', '--', ...paths], { cwd: repo, encoding: 'utf8' })
    expect(tracked.status).toBe(0)
    expect(tracked.stdout).toBe('')
  }
})

test('a missing or empty file keeps the stock server and never generates a launcher', () => {
  const { root, path, write } = checkout()
  const commands: string[][] = []
  execute(root, ['build', '--release'], args => commands.push(args))
  write(manifest, '# no plugins\n')
  execute(root, ['check'], args => commands.push(args))
  expect(commands).toEqual([
    ['--offline', 'build', '--locked', '-p', 'rchat-server', '--bin', 'server', '--release'],
    ['--offline', 'check', '--locked', '-p', 'rchat-server', '--bin', 'server'],
  ])
  expect(existsSync(path(generated))).toBe(false)
  expect(existsSync(path(lockfile))).toBe(false)
})

test('a disposable build directory cannot receive generated Rust source', () => {
  const { path } = checkout()
  const disposable = path('.build')
  mkdirSync(disposable)
  for (const args of [['new', 'demo'], ['sync'], ['check'], ['build']])
    expect(() => execute(disposable, args, noCargo)).toThrow(/outside \.build/)
  expect(existsSync(join(disposable, 'plugins'))).toBe(false)
})

test('IDs enforce the host grammar, reserved names and both directions of table overlap', () => {
  for (const id of ['a', 'A1', '9abc', 'a-b', 'a'.repeat(25), 'corea', 'rchat', 'admin2', 'xq'])
    expect(() => validateId(id, [])).toThrow(/Invalid or reserved/)
  expect(validateId('a'.repeat(24), [])).toHaveLength(24)
  expect(validateId('notes', ['note'])).toBe('notes')
  expect(() => validateId('note', ['note'])).toThrow(/Duplicate/)
  expect(() => validateId('note_en', ['note'])).toThrow(/Overlapping/)
  expect(() => validateId('note', ['note_en'])).toThrow(/Overlapping/)
})

test('new initializes a standalone local plugin and does not overwrite a crate or operator edits', () => {
  const { root, path, write, add } = checkout()
  write(manifest, '# keep this\n')
  add('club-quiet')
  expect(read(path(manifest))).toStartWith('# keep this\n')
  expect(inspect(root).plugins[0]).toMatchObject({
    id: 'club_quiet',
    name: 'club-quiet',
    version: '0.1.0',
    tier: 'stable',
  })
  expect(read(path('plugins/local/club-quiet/src/lib.rs'))).toContain(
    'plugin!(QuietChannels, "club_quiet")'
  )
  expect(() => add('club_quiet')).toThrow(/Duplicate/)
  expect(() =>
    execute(root, ['new', 'other', '--path', 'plugins/local/club-quiet'], noCargo)
  ).toThrow()
  expect(inspect(root).plugins).toHaveLength(1)
})

test('bad operator paths, remote sources, unsupported flags and misspellings fail before Cargo', () => {
  const { root, write } = checkout()
  for (const entry of [
    'path="/tmp/other"',
    'path="plugins/local/../../crates/server-api"',
    'path="plugins/.build"',
    'path="plugins/local/.launcher"',
    'git="https://example.invalid/plugin"\nrev="abcdef"',
    'path="templates/server-plugin"\nprioirty=4',
    'path="templates/server-plugin"\nfeatures=["bad"]',
    'path="templates/server-plugin"\nfeatures="bad"',
  ]) {
    write(manifest, '[[plugin]]\n' + entry)
    expect(() => execute(root, ['build'], noCargo)).toThrow(/local path|Unknown key|feature/)
  }
  expect(() => execute(root, ['check', '--release'], noCargo)).toThrow(/From the RChat/)
  expect(() => execute(root, ['build', '--no-check'], noCargo)).toThrow()
  expect(() =>
    execute(root, ['new', 'hello', '--path', 'plugins/local/../escape'], noCargo)
  ).toThrow()
})

test('paths refuse symlinks in plugins, source files, manifests and generated directories', () => {
  const { root, path, write, add } = checkout()
  add()
  symlinkSync(path(plugin), path('plugins/local/alias'), 'dir')
  write(manifest, '[[plugin]]\npath="plugins/local/alias"')
  expect(() => inspect(root)).toThrow(/symlinks/)
  write(manifest, `[[plugin]]\npath="${plugin}"`)
  const link = path(plugin + '/src/nested.rs')
  symlinkSync(path('Cargo.toml'), link)
  expect(() => inspect(root)).toThrow(/symlink/)
  rmSync(link)
  symlinkSync(path('apps/server'), path(generated), 'dir')
  expect(() => execute(root, ['check'], noCargo)).toThrow(/symlinks/)
  expect(read(path('apps/server/Cargo.toml'))).toContain('name="rchat-server"')
  rmSync(path(manifest))
  symlinkSync(path('Cargo.toml'), path(manifest))
  expect(() => inspect(root)).toThrow(/regular file/)
})

test('versions and ranges are checked against both checkout manifests and the local API edge', () => {
  const { root, path, write, add, replace } = checkout()
  add()
  const orig = read(path(cargo))
  for (const version of ['0.1', '0.1.0-dev', '00.1.0', '1.0.0+build']) {
    write(cargo, orig.replace('0.1.0', version))
    expect(() => inspect(root)).toThrow(/stable/)
  }
  for (const range of ['>=1.0.0', '<0.9.8', 'nonsense', '>=0.9.0,', '0.9.9-beta']) {
    write(cargo, orig.replace('>=0.9.0, <0.11', range))
    expect(() => inspect(root)).toThrow(/requires/)
  }
  write(cargo, orig.replace('version = "1"', 'version = "^2.0"'))
  expect(() => inspect(root)).toThrow(/rchat-server-api requires/)
  write(cargo, orig.replace('crates/server-api', 'crates/other-api'))
  expect(() => inspect(root)).toThrow(/must point to/)
  write(cargo, orig)
  replace(cargo, 'version = "1"', 'version = "1", features = ["unstable"]')
  expect(inspect(root).plugins[0].tier).toBe('unstable')
  replace(cargo, 'id = "quiet_channels"', '')
  expect(inspect(root).plugins[0].id).toBe('quiet_channels')
})

test('pins follow local helper contents, Cargo.toml, the API and features, ignoring editor files', () => {
  const { root, path, write, add } = checkout()
  add()
  const helper = 'plugins/local/helpers'
  mkdirSync(path(helper + '/src'), { recursive: true })
  write(helper + '/Cargo.toml', '[package]\nname="helper"\nversion="0.1.0"')
  write(helper + '/src/lib.rs', 'pub const MAX: usize = 2;')
  appendFileSync(
    path(cargo),
    '\n[dependencies.helper]\npath="../helpers"\n[features]\nmetrics=[]\n'
  )
  const hash = () => inspect(root).plugins[0].hash
  const first = hash()
  expect(first).toMatch(/^[a-f0-9]{64}$/)
  write(lib + '~', 'editor backup')
  expect(hash()).toBe(first)
  for (const file of [lib, cargo, helper + '/src/lib.rs', 'crates/server-api/src/lib.rs']) {
    const old = hash()
    appendFileSync(path(file), '\n')
    expect(hash()).not.toBe(old)
  }
  const old = hash()
  appendFileSync(path(manifest), 'features=["metrics"]\n')
  expect(hash()).not.toBe(old)
  appendFileSync(
    path(helper + '/Cargo.toml'),
    '\n[dependencies]\nnet = { git = "https://example.invalid/net" }'
  )
  expect(() => inspect(root)).toThrow(/Unknown key 'git'/)
})

test('operator ID, version and SHA-256 claims never override source facts', () => {
  const { root, path, write, add } = checkout()
  add()
  const config = read(path(manifest))
  const { hash } = inspect(root).plugins[0]
  for (const field of ['id="fake"', 'version="9.9.9"', `sha256="${'0'.repeat(64)}"`]) {
    write(manifest, config + field)
    expect(() => execute(root, ['sync'], noCargo)).toThrow(/pinned/)
  }
  write(manifest, config + `id="quiet_channels"\nversion="0.1.0"\nsha256="${hash}"\n`)
  expect(inspect(root).plugins[0].hash).toBe(hash)
  appendFileSync(path(lib), '\n')
  expect(() => execute(root, ['build'], noCargo)).toThrow(/pinned sha256/)
})

test('the CLI lists the actual sources as JSON and a compact label without creating a workspace', () => {
  const { root, path, add } = checkout()
  add()
  const list = (flag: string) => {
    const proc = spawnSync(
      process.execPath,
      [join(repo, 'scripts/server_plugins.ts'), 'list', flag],
      {
        cwd: root,
        encoding: 'utf8',
      }
    )
    if (proc.status !== 0) throw new Error(proc.stderr)
    return proc.stdout.trim()
  }
  const { plugins } = inspect(root)
  expect(JSON.parse(list('--json'))).toEqual(plugins)
  expect(list('--label')).toBe('quiet_channels@0.1.0#' + plugins[0].hash.slice(0, 16))
  expect(existsSync(path(generated))).toBe(false)
})

test('resolution stops before tests if Cargo selects an unpinned upstream dependency', () => {
  const { root, path, add } = checkout()
  add()
  expect(() =>
    execute(root, ['check'], args => {
      expect(args[1]).toBe('tree')
      appendFileSync(
        path(generated + '/Cargo.lock'),
        '\n[[package]]\nname="changed"\nversion="1.0.0"\nsource="registry+unexpected"\n'
      )
    })
  ).toThrow(/changed a pinned dependency/)
  expect(existsSync(path(lockfile))).toBe(false)
})

test('a build checks the isolated crates and the ordered set before building the locked launcher', () => {
  const { root, path, add } = checkout()
  add('match')
  add('other')
  const calls: string[][] = []
  execute(root, ['build', '--release'], args => calls.push(args))
  expect(calls.every(args => args[0] === '--offline')).toBe(true)
  expect(calls.map(args => args[1])).toEqual([
    'tree',
    'check',
    'rustc',
    'test',
    'check',
    'rustc',
    'test',
    'test',
    'build',
  ])
  expect(calls[2]).toContain('-Funsafe_code')
  expect(calls.at(-2)).toContain('rchat-server')
  expect(calls.at(-1)).toContain('--locked')
  expect(calls.at(-1)).toContain('--release')
  const main = read(path(generated + '/src/main.rs'))
  expect(main.indexOf('("match", plug0::PLUGIN)')).toBeLessThan(
    main.indexOf('("other", plug1::PLUGIN)')
  )
  expect(main).toContain('server_plugins::install_with_metadata(plugins, metadata)')
  expect(main).toContain('rchat_server::server_plugins::check_installed()')
  expect(existsSync(path(generated + '/src/registration.rs'))).toBe(false)
  expect(main).toContain('rchat_server::cli::run(std::env::args_os().collect())')
  expect(main).toContain('use rchat_server::server_plugins::BuildInfo;')
  const rows = [...main.matchAll(/BuildInfo \{([^}]+)\}/g)].map(row =>
    Object.fromEntries(
      [...row[1].matchAll(/(\w+): "([^"]*)"/g)].map(([, key, value]) => [key, value])
    )
  )
  expect(rows).toEqual(
    inspect(root).plugins.map(({ id, version, tier, hash, source }) => ({
      id,
      version,
      tier,
      hash,
      source,
    }))
  )
  const doc = Bun.TOML.parse(read(path(generated + '/Cargo.toml')))
  expect(doc).toMatchObject({
    workspace: {},
    profile: { release: { lto: 'thin' } },
    dependencies: { 'rchat-server': { features: ['server-plugins'] }, plug0: { package: 'match' } },
  })
  const alone = read(path(generated + '/alone/match/Cargo.toml'))
  expect(alone).toContain('registration')
  expect(alone).not.toContain('other')
  expect(alone).not.toContain('apps/server')
})

test('source changes and lock edits require an explicit sync, and failed checks block builds', () => {
  const { root, path, add } = checkout()
  add()
  const stub = () => {}
  execute(root, ['sync'], stub)
  for (const file of [lib, 'Cargo.lock', lockfile]) {
    appendFileSync(path(file), '\n')
    expect(() => execute(root, ['check'], noCargo)).toThrow(/Review changes/)
    execute(root, ['sync'], stub)
  }
  const calls: string[] = []
  expect(() =>
    execute(root, ['build'], args => {
      calls.push(args[1])
      if (args[1] === 'test') throw new Error('plugin tests failed')
    })
  ).toThrow(/plugin tests failed/)
  expect(calls).not.toContain('build')
})

test('Cargo checks the template, lint, registered handlers and actual META.id in isolation', () => {
  const { root, path, add, replace } = checkout()
  add()
  const alone = path(generated + '/alone/quiet_channels/Cargo.toml')
  function check() {
    // Only the isolated plugin workspace uses Cargo. Nothing builds the server.
    execute(root, ['sync'], () => {})
    let output = ''
    execute(root, ['check'], args => {
      if (!args.includes(alone)) return
      const result = spawnSync('cargo', args, { cwd: root, encoding: 'utf8' })
      if (result.status !== 0) throw new Error(result.stdout + result.stderr)
      output += result.stdout
    })
    return output
  }
  const output = check()
  expect(output).toContain('only_channels_with_the_prefix_are_restricted ... ok')
  expect(output).toContain('handlers_register_together ... ok')
  replace(lib, 'forbid(unsafe_code)', 'allow(unsafe_code)')
  expect(check).toThrow(/unsafe_code/)
  replace(lib, 'allow(unsafe_code)', 'forbid(unsafe_code)')
  replace(lib, 'OnFail::Deny', 'OnFail::Refuse')
  expect(check).toThrow(/invalid on_fail on gate.send@1/)
  replace(lib, 'QuietChannels, "quiet_channels"', 'QuietChannels, "different"')
  expect(check).toThrow(/plugin id does not match Cargo.toml/)
}, 30000)
