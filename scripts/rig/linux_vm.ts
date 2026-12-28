// Guest only. linux_vm.sh boots a new kernel for each phase with a shared scratch disk.
import { Database } from 'bun:sqlite'
import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { community, readBack, seed } from '../load/upgrade'

const phase = process.argv[2]
assert(phase === 'seed' || phase === 'verify')
assert.equal(process.cwd(), '/data')
assert.equal(process.getuid?.(), 1000)
const boot = readFileSync('/proc/sys/kernel/random/boot_id', 'utf8').trim()
console.log(`Guest boot ${boot}, phase ${phase}, UID 1000`)
const database = 'rchat.db'
assert.equal(existsSync(database), phase === 'verify')
const api = 'http://127.0.0.1:3000/api/v1'
const server = Bun.spawn(['/bin/server'], {
  env: {
    APP_MODE: 'api-only',
    DATABASE_URL: database,
    HOST: '127.0.0.1',
    SERVER_PORT: '3000',
    RUST_LOG: 'warn',
  },
  stdout: 'inherit',
  stderr: 'inherit',
})
try {
  const deadline = Date.now() + 90_000
  for (;;) {
    assert.equal(server.exitCode, null, 'server exited during startup')
    assert.equal(server.signalCode, null, 'server killed during startup')
    assert(Date.now() < deadline, 'readiness timed out')
    const ready = await fetch(api + '/ready', {
      redirect: 'error',
      signal: AbortSignal.timeout(2000),
    }).catch(() => null)
    if (ready?.status === 200) {
      assert.equal((await ready.json()).ok, true)
      console.log('GET /api/v1/ready returned 200 and ok=true')
      break
    }
    await ready?.body?.cancel()
    await Bun.sleep(250)
  }

  if (phase === 'seed') {
    const state = await seed(api)
    await readBack(api, state)
    writeFileSync('sessions.json', JSON.stringify(state), { mode: 0o600 })
    console.log('Created two accounts and verified channel, thread and direct messages')
  } else {
    const state = JSON.parse(readFileSync('sessions.json', 'utf8'))
    await readBack(api, state)
    console.log('Restored sessions, membership, login, channel, thread and direct messages')
    await community(api, state)
    console.log('Verified admission, role panel, staff notes, XP visibility and giveaway reroll')
  }
} finally {
  server.kill('SIGTERM')
  assert.equal(await server.exited, 0, 'server failed to shut down cleanly')
}
const db = new Database(database, { readonly: true })
assert.deepEqual(db.query('PRAGMA integrity_check').values(), [['ok']])
assert.deepEqual(db.query('PRAGMA foreign_key_check').values(), [])
db.close()
console.log('Clean SIGTERM exit and SQLite integrity and foreign key checks passed')
