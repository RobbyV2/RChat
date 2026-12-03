import { afterEach, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { parseArgs } from './build_stamp'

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
  writeFileSync(join(dir, '.gitignore'), 'target/\nout.txt\nruns.txt\nsecret.env\n')
  writeFileSync(join(dir, 'src.txt'), 'one')
  git('add', '.')
  const build = (
    env: Record<string, string> = {},
    command = 'cat src.txt > out.txt && echo x >> runs.txt'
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
})

test('a failed build leaves no stamp, so the next run builds', () => {
  const r = repo()
  expect(r.build({}, 'echo x >> runs.txt && false').status).not.toBe(0)
  r.build()
  expect(r.runs()).toBe(2)
})

test('the command follows the double dash and options repeat', () => {
  const a = parseArgs(['web', '--in', 'a', 'b', '--file', 'c', '--in', 'd', '--', 'make', 'it'])
  expect(a).toEqual({
    name: 'web',
    inputs: ['a', 'b', 'd'],
    files: ['c'],
    env: [],
    outputs: [],
    command: 'make it',
  })
  expect(() => parseArgs(['web', '--in', 'a'])).toThrow()
  expect(() => parseArgs(['Bad Name', '--', 'x'])).toThrow()
})
