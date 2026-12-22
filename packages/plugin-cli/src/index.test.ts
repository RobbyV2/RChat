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
