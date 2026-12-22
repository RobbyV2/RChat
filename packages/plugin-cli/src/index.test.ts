import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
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

test('keygen, signed export and verify provide a portable package signature', () => {
  const dir = mkdtempSync(join(tmpdir(), 'rchat-plugin-sign-'))
  try {
    const destination = join(dir, 'demo')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'new', 'demo', destination], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)

    const key = join(dir, 'publisher.key')
    const generated = spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'keygen', key], {
      cwd: process.cwd(),
      encoding: 'utf8',
    })
    expect(generated.status).toBe(0)
    expect(readFileSync(key, 'utf8').trim()).toMatch(/^[A-Za-z0-9_-]{43}$/)
    expect(statSync(key).mode & 0o777).toBe(0o600)

    const unsigned = join(dir, 'unsigned.rchat-plugin')
    const signed = join(dir, 'signed.rchat-plugin')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'export', destination, unsigned], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)
    const exported = spawnSync(
      'bun',
      ['packages/plugin-cli/src/index.ts', 'export', destination, signed, key],
      { cwd: process.cwd(), encoding: 'utf8' }
    )
    expect(exported.status).toBe(0)
    expect(Buffer.from(readFileSync(signed)).includes(Buffer.from('SIGNATURE'))).toBe(true)

    const verified = spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'verify', signed], {
      cwd: process.cwd(),
      encoding: 'utf8',
    })
    expect(verified.status).toBe(0)
    expect(verified.stdout).toContain('Verified Ed25519 package signer')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'verify', unsigned], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(2)

    const tampered = join(dir, 'tampered.rchat-plugin')
    const tamperedBytes = Buffer.from(readFileSync(signed))
    const worker = tamperedBytes.indexOf(Buffer.from('import { definePlugin'))
    expect(worker).toBeGreaterThan(0)
    tamperedBytes[worker] ^= 1
    writeFileSync(tampered, tamperedBytes)
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'verify', tampered], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(2)

    const resigned = join(dir, 'resigned.rchat-plugin')
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'sign', unsigned, key, resigned], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)
    expect(
      spawnSync('bun', ['packages/plugin-cli/src/index.ts', 'verify', resigned], {
        cwd: process.cwd(),
        encoding: 'utf8',
      }).status
    ).toBe(0)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
