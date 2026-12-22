import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from 'bun:test'
import { spawnSync } from 'node:child_process'

test('new creates a local plugin project and doctor accepts it', () => {
  const dir = mkdtempSync(join(tmpdir(), 'rchat-plugin-'))
  try {
    const destination = join(dir, 'demo')
    const created = spawnSync(
      'bun',
      ['packages/plugin-cli/src/index.ts', 'new', 'demo', destination],
      { cwd: process.cwd(), encoding: 'utf8' }
    )
    expect(created.status).toBe(0)
    expect(readFileSync(join(destination, 'plugin.toml'), 'utf8')).toContain('id = "demo"')
    const checked = spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'doctor', destination], {
      cwd: process.cwd(),
      encoding: 'utf8',
    })
    expect(checked.status).toBe(0)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('plan and export are deterministic for a plugin project', () => {
  const dir = mkdtempSync(join(tmpdir(), 'rchat-plugin-plan-'))
  try {
    const destination = join(dir, 'demo')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'new', 'demo', destination], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)

    const planned = spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'plan', destination], {
      cwd: process.cwd(),
      encoding: 'utf8',
    })
    expect(planned.status).toBe(0)
    const build = JSON.parse(readFileSync(join(destination, 'rchat-build.json'), 'utf8'))
    expect(build).toMatchObject({
      version: 1,
      plugin: { id: 'demo', version: '0.1.0' },
      entry: 'worker.js',
    })
    expect(build.files).toHaveLength(1)
    expect(build.files[0].sha256).toMatch(/^[0-9a-f]{64}$/)

    const first = join(dir, 'first.rchat-plugin')
    const second = join(dir, 'second.rchat-plugin')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'export', destination, first], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'export', destination, second], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)
    const packageBytes = readFileSync(first)
    expect(packageBytes.equals(readFileSync(second))).toBe(true)
    expect(packageBytes.includes(Buffer.from('manifest.json'))).toBe(true)
    expect(packageBytes.includes(Buffer.from('worker.js'))).toBe(true)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
