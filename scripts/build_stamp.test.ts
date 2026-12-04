import { afterEach, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { BUILDS, parseArgs } from './build_stamp'

const script = join(import.meta.dir, 'build_stamp.ts')
const dirs: string[] = []
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

// A repository with one source file and a build that copies it and counts its runs.
const repo = () => {
  const dir = mkdtempSync(join(tmpdir(), 'rchat-stamp-'))
  dirs.push(dir)
  const git = (...args: string[]) => spawnSync('git', args, { cwd: dir, encoding: 'utf8' })
  git('init', '-q')
  writeFileSync(join(dir, '.gitignore'), 'target/\nout.txt\nruns.txt\nsecret.env\nversion.sh\n')
  writeFileSync(join(dir, 'src.txt'), 'one')
  git('add', '.')
  const build = (
    env: Record<string, string> = {},
    command = 'cat src.txt > out.txt && echo x >> runs.txt',
    options: string[] = []
  ) =>
    spawnSync(
      process.execPath,
      [
        script,
        'demo',
        '--in',
        'src.txt',
        '--file',
        'secret.env',
        '--env',
        'DEMO_*',
        '--out',
        'out.txt',
        ...options,
        '--',
        command,
      ],
      { cwd: dir, encoding: 'utf8', env: { ...process.env, CARGO_TARGET_DIR: '', ...env } }
    )
  const runs = () =>
    existsSync(join(dir, 'runs.txt')) ? readFileSync(join(dir, 'runs.txt'), 'utf8').length / 2 : 0
  return { dir, build, runs }
}

test('an unchanged build is skipped and any changed input, setting or output builds again', () => {
  const r = repo()
  expect(r.build().status).toBe(0)
  expect(r.runs()).toBe(1)
  expect(r.build().stdout).toContain('up to date')
  expect(r.runs()).toBe(1)
  writeFileSync(join(r.dir, 'src.txt'), 'two')
  r.build()
  expect(r.runs()).toBe(2)
  writeFileSync(join(r.dir, 'secret.env'), 'A=1')
  r.build()
  expect(r.runs()).toBe(3)
  r.build({ DEMO_URL: 'https://a.example' })
  expect(r.runs()).toBe(4)
  r.build({ DEMO_URL: 'https://a.example' })
  expect(r.runs()).toBe(4)
  writeFileSync(join(r.dir, 'untracked.txt'), 'new')
  r.build({ DEMO_URL: 'https://a.example' })
  expect(r.runs()).toBe(4)
  writeFileSync(join(r.dir, 'out.txt'), 'overwritten by another build')
  r.build({ DEMO_URL: 'https://a.example' })
  expect(r.runs()).toBe(5)
  r.build({ DEMO_URL: 'https://a.example', RCHAT_REBUILD: '1' })
  expect(r.runs()).toBe(6)
}, 60_000)

test('a failed build leaves no stamp, so the next run builds', () => {
  const r = repo()
  expect(r.build({}, 'echo x >> runs.txt && false').status).not.toBe(0)
  r.build()
  expect(r.runs()).toBe(2)
}, 60_000)

test('the command follows the double dash and options repeat', () => {
  const a = parseArgs(['web', '--in', 'a', 'b', '--file', 'c', '--in', 'd', '--', 'make', 'it'])
  expect(a).toEqual({
    name: 'web',
    inputs: ['a', 'b', 'd'],
    files: ['c'],
    env: [],
    tools: [],
    outputs: [],
    command: 'make it',
  })
  expect(() => parseArgs(['web', '--in', 'a'])).toThrow()
  expect(() => parseArgs(['Bad Name', '--', 'x'])).toThrow()
})

test('a shared build is named alone', () => {
  expect(parseArgs(['wasm'])).toEqual({ name: 'wasm', ...BUILDS.wasm })
  expect(() => parseArgs(['unknown'])).toThrow()
  expect(() => parseArgs(['wasm', '--in', 'a'])).toThrow()
  for (const [name, build] of Object.entries(BUILDS)) {
    expect(name).toMatch(/^[a-z0-9-]+$/)
    expect(build.inputs.length).toBeGreaterThan(0)
    expect(build.outputs.length).toBeGreaterThan(0)
  }
})

// Bun runs package scripts through its own shell on Windows, where a word with a pattern that
// matches no file ends the script.
test("the app build's package script runs under Bun's shell", () => {
  const root = join(import.meta.dir, '..')
  const scripts = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')).scripts
  expect(scripts['build:tauri']).toBe('bun scripts/build_stamp.ts tauri')
  const r = spawnSync(process.execPath, ['run', '--shell=bun', 'build:tauri', '--cache'], {
    cwd: root,
    encoding: 'utf8',
  })
  expect([r.status, r.stderr.includes('no matches found')]).toEqual([0, false])
  const [key, ...paths] = r.stdout.trim().split('\n')
  expect(key).toMatch(/^[0-9a-f]{64}$/)
  expect(paths.slice(0, 2)).toEqual(['apps/web/out/index.html', 'apps/web/public/wasm'])
}, 60_000)

test('the version a tool prints is an input', () => {
  const r = repo()
  const tool = ['--tool', 'sh version.sh']
  writeFileSync(join(r.dir, 'version.sh'), 'echo compiler 1')
  r.build({}, undefined, tool)
  r.build({}, undefined, tool)
  expect(r.runs()).toBe(1)
  writeFileSync(join(r.dir, 'version.sh'), 'echo compiler 2')
  r.build({}, undefined, tool)
  expect(r.runs()).toBe(2)
}, 60_000)

test('the cache entry is the hash the stamp holds, the outputs and the stamp, and builds nothing', () => {
  const r = repo()
  const entry = () => r.build({}, undefined, ['--cache']).stdout
  const [key, ...paths] = entry().trim().split('\n')
  expect(key).toMatch(/^[0-9a-f]{64}$/)
  expect(paths).toEqual(['out.txt', 'target/rchat-stamps/demo.json'])
  expect(r.runs()).toBe(0)
  r.build()
  expect(JSON.parse(readFileSync(join(r.dir, paths[1]), 'utf8')).inputs).toBe(key)
  expect(entry().split('\n')[0]).toBe(key)
  writeFileSync(join(r.dir, 'src.txt'), 'two')
  expect(entry().split('\n')[0]).not.toBe(key)
  const elsewhere = mkdtempSync(join(tmpdir(), 'rchat-stamp-target-'))
  dirs.push(elsewhere)
  expect(r.build({ CARGO_TARGET_DIR: elsewhere }, undefined, ['--cache']).stdout).toContain(
    `\n${join(elsewhere, 'rchat-stamps/demo.json')}\n`
  )
}, 60_000)

// What a cache does: packs the entry's paths in one checkout and unpacks them in another.
const restore = (from: string, into: string, paths: string[]) => {
  const archive = join(from, 'target', 'cache.tar')
  expect(spawnSync('tar', ['--posix', '-cf', archive, ...paths], { cwd: from }).status).toBe(0)
  expect(spawnSync('tar', ['-xf', archive], { cwd: into }).status).toBe(0)
}

test('a build restored into another checkout is up to date only when its inputs match', () => {
  const built = repo()
  built.build()
  const paths = built.build({}, undefined, ['--cache']).stdout.trim().split('\n').slice(1)

  const same = repo()
  restore(built.dir, same.dir, paths)
  expect(same.build().stdout).toContain('up to date')
  expect(same.runs()).toBe(0)

  const changed = repo()
  writeFileSync(join(changed.dir, 'src.txt'), 'two')
  restore(built.dir, changed.dir, paths)
  changed.build()
  expect(changed.runs()).toBe(1)
  expect(readFileSync(join(changed.dir, 'out.txt'), 'utf8')).toBe('two')

  const damaged = repo()
  restore(built.dir, damaged.dir, paths)
  writeFileSync(join(damaged.dir, 'out.txt'), 'not what the build wrote')
  damaged.build()
  expect(damaged.runs()).toBe(1)
}, 60_000)
