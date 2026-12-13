import { describe, expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const ROOT = join(import.meta.dir, '..')
const read = (path: string) => readFileSync(join(ROOT, path), 'utf8')

describe('opt-in PGO server build', () => {
  test('script parses cleanly and prints dry-run steps', () => {
    const parse = spawnSync('bash', ['-n', 'scripts/pgo-server.sh'], {
      cwd: ROOT,
      encoding: 'utf8',
    })
    expect(parse.status).toBe(0)

    const dry = spawnSync('bash', ['scripts/pgo-server.sh', '--dry-run'], {
      cwd: ROOT,
      encoding: 'utf8',
    })
    expect(dry.status).toBe(0)
    expect(dry.stdout).toContain('-Cprofile-generate=')
    expect(dry.stdout).toContain('llvm-profdata merge')
    expect(dry.stdout).toContain('-Cprofile-use=')
  })

  test('PGO is strictly opt-in and never enabled in CI, releases, Docker, or default builds', () => {
    for (const file of readdirSync(join(ROOT, '.github/workflows'))) {
      const text = read(`.github/workflows/${file}`)
      expect(text).not.toContain('pgo-server.sh')
      expect(text).not.toContain('profile-generate')
      expect(text).not.toContain('profile-use')
    }

    const dockerfile = read('Dockerfile')
    expect(dockerfile).not.toContain('pgo-server.sh')
    expect(dockerfile).not.toContain('profile-generate')
    expect(dockerfile).not.toContain('profile-use')

    const buildJust = read('jfiles/src/build.just')
    expect(buildJust).toContain('build-api-pgo:')
    expect(buildJust).not.toMatch(/^build-all:.*pgo/m)
  })
})
