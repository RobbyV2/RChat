import { describe, expect, test } from 'bun:test'
import { spawn, spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

// The migration fixture under Bun: its store on disk with the real P2P schema, and the built
// process from start to stop.

const root = join(import.meta.dir, '..')

const scratch = () => mkdtempSync(join(tmpdir(), 'rchat-bridge-'))

const probe = (dir: string, phase: string) => {
  const run = spawnSync('bun', [join(import.meta.dir, 'bridge_store_probe.ts'), dir, phase], {
    cwd: root,
    encoding: 'utf8',
  })
  expect(run.stderr.trim()).toBe('')
  return JSON.parse(run.stdout.trim().split('\n').pop()!) as Record<string, unknown>
}

describe('the bridge store', () => {
  test('keeps the identity, plain and sealed rooms across a restart', () => {
    const dir = scratch()
    try {
      const first = probe(dir, 'write')
      expect(first).toMatchObject({
        name: 'Widget bridge',
        count: 400,
        newest: 'sealed-199',
        body: 'kept-under-the-device-key 7',
        bytes: [1, 2, 7],
        big: 2 ** 53 - 1,
        secrets: '600',
      })
      expect(String(first.peer)).toMatch(/^rcp-[a-z2-7]{26}$/)
      expect(first.plainOnDisk).toBe(true)
      const again = probe(dir, 'read')
      expect(again).toEqual(first)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }, 120_000)

  test('a sealed room is not readable in the files', () => {
    const dir = scratch()
    try {
      const run = spawnSync(
        'bun',
        [
          '-e',
          `
          const { installRuntime } = await import(${JSON.stringify(join(root, 'apps/web/app/lib/p2p/bridge/runtime.ts'))})
          await installRuntime({ dataDir: ${JSON.stringify(dir)} })
          const { P2pStore } = await import(${JSON.stringify(join(root, 'apps/web/app/lib/p2p/db.ts'))})
          const store = await P2pStore.create('rchat-p2p:bridge')
          await store.sealing.setRoom('r', true)
          await store.db.put('events', { id: 'e1', room: 'r', type: 'msg', sender: 's', wire: { ev: { body: 'only-for-members' } }, depth: 0, effTs: 0, sortKey: '0', receivedAt: 0, seq: 0, redacted: false })
          const back = await store.db.get('events', 'e1')
          store.close()
          const { readdirSync, readFileSync } = await import('node:fs')
          const dbs = ${JSON.stringify(join(dir, 'db'))}
          const found = readdirSync(dbs).some(f => readFileSync(dbs + '/' + f).includes('only-for-members'))
          console.log(JSON.stringify({ body: back.wire.ev.body, found }))
          process.exit(0)
          `,
        ],
        { cwd: root, encoding: 'utf8' }
      )
      expect(run.stderr.trim()).toBe('')
      expect(JSON.parse(run.stdout.trim().split('\n').pop()!)).toEqual({
        body: 'only-for-members',
        found: false,
      })
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }, 120_000)
})

describe('the previous bridge build', () => {
  const started = (out: string, data: string) =>
    new Promise<string>((resolve, reject) => {
      const child = spawn('bun', [join(out, 'main.js')], {
        env: {
          ...process.env,
          BRIDGE_SECRET: 'test-secret',
          BRIDGE_API_URL: 'http://127.0.0.1:9',
          BRIDGE_DATA_DIR: data,
        },
        stdio: ['ignore', 'pipe', 'pipe'],
      })
      let text = ''
      const giveUp = setTimeout(() => {
        child.kill('SIGKILL')
        reject(new Error(`the bridge did not start: ${text}`))
      }, 60_000)
      const heard = (chunk: Buffer) => {
        text += chunk.toString()
        const line = /bridge (rcp-[a-z2-7]{26}) started/.exec(text)
        if (line) child.kill('SIGTERM')
      }
      child.stdout.on('data', heard)
      child.stderr.on('data', heard)
      child.on('exit', code => {
        clearTimeout(giveUp)
        const line = /bridge (rcp-[a-z2-7]{26}) started/.exec(text)
        if (line && code === 0) resolve(line[1])
        else reject(new Error(`exit ${code}: ${text}`))
      })
    })

  test('starts without a server to reach, stops on SIGTERM and keeps its identity', async () => {
    const dir = scratch()
    try {
      const out = join(dir, 'out')
      const build = spawnSync('bun', [join(import.meta.dir, 'build_legacy_bridge.ts'), out], {
        cwd: root,
        encoding: 'utf8',
      })
      expect(build.status).toBe(0)
      const data = join(dir, 'data')
      const first = await started(out, data)
      expect(await started(out, data)).toBe(first)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }, 240_000)

  test('refuses to start without its secret, naming the setting', () => {
    const run = spawnSync('bun', [join(root, 'scripts/fixtures/legacy_bridge.ts')], {
      cwd: root,
      encoding: 'utf8',
      env: { ...process.env, BRIDGE_SECRET: '', BRIDGE_SECRET_FILE: '' },
    })
    expect(run.status).not.toBe(0)
    expect(run.stderr).toContain('BRIDGE_SECRET or BRIDGE_SECRET_FILE must be set')
  }, 60_000)
})
