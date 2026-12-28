// A bounded, local-only check of delivery, privacy and read state across restarts.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { chmodSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { freePort } from '../identity/instance'
import { load, pct, pool, proc, sleep, uname } from './lib'
import { loadClient } from './pow'
import type { Subprocess } from 'bun'

const levels = [1, 4, 12, 24, 48]
const rounds = 8
const site = 'scaletest'
const host = '127.0.0.1'
const now = () => performance.now()
const report = (event: string, data: unknown) => console.log(event + ' ' + JSON.stringify(data))
const ms = (value: number) => +value.toFixed(2)
const stats = (values: number[]) => ({
  n: values.length,
  p50: ms(pct(values, 50)),
  p95: ms(pct(values, 95)),
  p99: ms(pct(values, 99)),
  max: ms(pct(values, 100)),
})
const exec = (cmd: string, ...args: string[]) =>
  execFileSync(cmd, args, { encoding: 'utf8', timeout: 30000 }).trim()

// Only the socket directory crosses the container boundary. Its parent is private to this run.
async function withPostgres(root: string, run: (database: string) => Promise<void>) {
  const socket = join(root, 'socket')
  mkdirSync(socket)
  chmodSync(socket, 0o777)
  const docker = (...args: string[]) =>
    exec('docker', '--host', 'unix:///var/run/docker.sock', ...args)
  const id = docker(
    'run',
    '-d',
    '--pull=never',
    '--network=none',
    '--cpus=1.5',
    '--memory=512m',
    '--tmpfs',
    '/var/lib/postgresql/data:rw,size=256m',
    '-v',
    socket + ':/socket',
    '-e',
    'POSTGRES_PASSWORD=' + crypto.randomUUID(),
    'postgres:16-alpine',
    '-c',
    'listen_addresses=',
    '-c',
    'unix_socket_directories=/var/run/postgresql,/socket',
    '-c',
    'shared_buffers=32MB'
  )
  try {
    const until = now() + 60000
    while (docker('exec', id, 'cat', '/proc/1/comm') !== 'postgres') {
      if (now() >= until) throw Error('PostgreSQL startup timed out')
      await sleep(250)
    }
    docker(
      'exec',
      id,
      'sh',
      '-ec',
      'for i in $(seq 1 30); do pg_isready -U postgres && exit 0; sleep 1; done; exit 1'
    )
    console.log(docker('exec', id, 'psql', '-U', 'postgres', '-Atc', 'SELECT version()'))
    await run('postgres://postgres@' + encodeURIComponent(socket) + '/postgres')
  } finally {
    docker('rm', '-f', '-v', id)
    console.log('Removed PostgreSQL test container')
  }
}

type User = { name: string; token: string; api: ReturnType<typeof loadClient> }
type Message = { id: number; channel_id: number; author: { username: string }; content: string }
const row = (m: Message) => [m.id, m.channel_id, m.author.username, m.content] as const
type Row = ReturnType<typeof row>
type Stage = { n: number; cid: number; rows: Row[]; last: Map<string, number> }
type Session = {
  user: User
  ws: WebSocket
  messages: Map<number, Row>
  pending: Map<number, number>
}

async function check(bin: string, root: string, database: string) {
  const pg = database.startsWith('postgres:')
  const port = await freePort()
  const base = 'http://' + host + ':' + port
  const version = exec(bin, 'version')
  const statuses: Record<number, number> = {}
  const users: User[] = []
  const password = crypto.randomUUID()
  const env = {
    DATABASE_URL: database,
    HOST: host,
    SERVER_PORT: String(port),
    PORT: String(await freePort()),
    APP_MODE: 'api-only',
    PEERJS_BUILTIN: 'false',
    FEATURE_POW: 'off',
    TRUST_PROXY: 'true',
    RATE_LIMIT_PER_SECOND: '1000',
    RATE_LIMIT_BURST: '100000',
    TOKIO_WORKER_THREADS: '2',
    RUST_LOG: 'warn',
    ...(pg ? { DATABASE_MAX_CONNECTIONS: '8' } : { DATABASE_READ_CONNECTIONS: '4' }),
  }
  let running: Subprocess | undefined
  async function serve(run: (pid: number) => Promise<void>) {
    const server = Bun.spawn([bin], { env, cwd: root, stdout: 'inherit', stderr: 'inherit' })
    running = server
    try {
      const until = now() + 60000
      while (now() < until) {
        if (server.exitCode !== null || server.signalCode !== null)
          throw Error('Server exited early')
        const ready = await fetch(base + '/api/v1/ready', {
          redirect: 'error',
          signal: AbortSignal.timeout(1500),
        }).catch(() => null)
        if (ready?.ok) {
          assert.equal(exec('/proc/' + server.pid + '/exe', 'version'), version)
          const listeners = exec('ss', '-H', '-ltpn')
            .split('\n')
            .filter(s => s.includes('pid=' + server.pid + ','))
            .map(s => s.trim().split(/\s+/)[3])
          assert.deepEqual(listeners, [host + ':' + port])
          report('ready', {
            time: new Date().toISOString(),
            pid: server.pid,
            listeners,
            rss: ms(proc(server.pid).rss / 1048576),
          })
          return await run(server.pid)
        }
        await sleep(100)
      }
      throw Error('Server was not ready within one minute')
    } finally {
      running = undefined
      server.kill('SIGTERM')
      const guard = setTimeout(() => server.kill('SIGKILL'), 15000)
      const code = await server.exited
      clearTimeout(guard)
      report('stop', { pid: server.pid, code, signal: server.signalCode })
      assert.equal(code, 0)
    }
  }

  async function call<T>(user: User, path: string, body?: unknown, samples?: number[]): Promise<T> {
    const start = now()
    const init = {
      method: body === undefined ? 'GET' : 'POST',
      body: JSON.stringify(body),
      headers: { 'Content-Type': 'application/json' },
      signal: AbortSignal.timeout(20000),
    }
    const r = await user.api.send('/api/v1' + path, init, body)
    const text = await r.text()
    samples?.push(now() - start)
    statuses[r.status] = (statuses[r.status] || 0) + 1
    if (r.status !== 200)
      throw Error(user.name + ' ' + path + ' HTTP ' + r.status + ' ' + text.slice(0, 120))
    return JSON.parse(text) as T
  }

  const roster = async (user: User, samples?: number[]) => {
    const list = await call<{ username: string }[]>(
      user,
      '/servers/' + site + '/members?limit=50',
      undefined,
      samples
    )
    assert.deepEqual(list.map(m => m.username).sort(), users.map(u => u.name).sort())
  }

  async function grow(n: number) {
    const start = now()
    const newcomers = Array.from({ length: n - users.length }, (_, j) => j + users.length)
    const reg: number[] = [],
      joined: number[] = []
    await pool(newcomers, 2, async i => {
      const name = uname(i),
        ip = '10.7.' + i + '.1'
      const guest = { name, token: '', api: loadClient(base, undefined, ip) }
      const { token, user } = await call<{ token: string; user: { username: string } }>(
        guest,
        '/auth/register',
        { username: name, password, avatar_kind: 'identicon' },
        reg
      )
      assert.ok(token && user.username === name)
      users[i] = { name, token, api: loadClient(base, token, ip) }
    })
    if (n === 1) await call(users[0], '/servers', { name: site })
    else
      await pool(newcomers, 4, async i => {
        const result = await call<{ name: string }>(
          users[i],
          '/servers/' + site + '/join',
          {},
          joined
        )
        assert.equal(result.name, site)
      })
    await roster(users[0])
    const { id } = await call<{ id: number }>(users[0], '/servers/' + site + '/channels', {
      name: 'stage-' + n,
    })
    report('grow', {
      n,
      id,
      registration: stats(reg),
      joins: joined.length ? stats(joined) : null,
      wall_ms: ms(now() - start),
      load: load(),
    })
    return id
  }

  type Unreads = { items: { scope: string; last_read: number; latest: number }[]; more: boolean }
  type Marker = { scope: string; last_read: number }
  async function audit({ n, cid, rows, last }: Stage, phase: 'before' | 'after') {
    let cursor = 0,
      pages = 0
    const history: Row[] = []
    while (pages <= Math.ceil(rows.length / 37)) {
      const page = await call<Message[]>(
        users[n - 1],
        '/channels/' + cid + '/messages?after=' + cursor + '&limit=37'
      )
      if (!page.length) break
      ++pages
      for (const m of page) {
        assert.ok(m.id > cursor)
        history.push(row(m))
        cursor = m.id
      }
    }
    assert.deepEqual(history, rows)
    const scope = 'c' + cid,
      max = rows[rows.length - 1][0]
    await pool(users.slice(0, n), 4, async u => {
      const { items, more } = await call<Unreads>(u, '/unreads')
      assert.equal(more, false)
      const at = last.get(u.name)
      // A stale read position must leave the true marker untouched.
      const stored = await call<Marker>(u, '/read', { scope, last_read: 1 })
      assert.equal(stored.last_read, at)
      const item = items.find(x => x.scope === scope)
      if (at === max) assert.equal(item, undefined)
      else {
        assert.ok(item)
        assert.equal(item.last_read, at)
        assert.equal(item.latest, max)
      }
    })
    report('audit', { phase, n, cid, pages, rows: history.length, positions: n })
  }

  async function stage(n: number, pid: number): Promise<Stage> {
    const cid = await grow(n)
    const scope = 'c' + cid,
      path = '/channels/' + cid + '/messages'
    const samples: Record<string, number[]> = {
      post: [],
      history: [],
      unreads: [],
      read: [],
      members: [],
      me: [],
      socket: [],
      delivery: [],
      receipts: [],
    }
    const sockets: Session[] = []
    const sent = new Map<string, number>(),
      last = new Map<string, number>()
    const rows: Row[] = [],
      faults: string[] = []
    let accepting = true

    const connect = async (user: User) => {
      const start = now()
      const payment = await user.api.socket()
      return await new Promise<void>((resolve, reject) => {
        const ws = new WebSocket(base.replace('http', 'ws') + '/api/v1/ws', {
          headers: payment.headers,
        })
        const session: Session = { ws, user, messages: new Map(), pending: new Map() }
        sockets.push(session)
        let ready = false
        const timer = setTimeout(() => reject(Error('WS timeout ' + user.name)), 15000)
        ws.onopen = () => {
          ws.send(JSON.stringify({ type: 'auth', token: user.token, trust: payment.token }))
          ws.send(JSON.stringify({ type: 'viewing', server: site }))
        }
        ws.onmessage = m => {
          const at = now()
          try {
            const event = JSON.parse(String(m.data))
            if (event.type === 'presence_snapshot' && !ready) {
              assert.equal(event.server, site)
              ready = true
              clearTimeout(timer)
              samples.socket.push(at - start)
              resolve()
            }
            if (event.type === 'message') {
              const msg: Message = event.message
              assert.equal(event.channel_id, cid)
              assert.equal(event.server, site)
              const t = sent.get(msg.content)
              assert.ok(t !== undefined, 'unknown message')
              assert.ok(!session.messages.has(msg.id), 'duplicate delivery ' + msg.id)
              session.messages.set(msg.id, row(msg))
              samples.delivery.push(at - t)
            }
            if (event.type === 'read_updated') {
              assert.equal(event.username, user.name)
              assert.equal(event.scope, scope)
              const t = session.pending.get(event.last_read)
              assert.ok(t !== undefined, 'unexpected read_updated')
              session.pending.delete(event.last_read)
              samples.receipts.push(at - t)
            }
          } catch (e) {
            faults.push(user.name + ' ' + String(e))
          }
        }
        ws.onerror = () => {
          faults.push('socket error ' + user.name)
          reject(Error('WS error ' + user.name))
        }
        ws.onclose = e => {
          clearTimeout(timer)
          if (accepting) faults.push('unexpected close ' + user.name + ' ' + e.code)
          if (!ready) reject(Error('WS closed before presence ' + user.name + ' ' + e.code))
        }
      })
    }

    const work = async ({ user, pending }: Session) => {
      for (let j = 0; j < rounds; j++) {
        const content = 'Standup ' + n + ' update ' + j + ' by ' + user.name + ' ☀'
        sent.set(content, now())
        const msg = await call<Message>(user, path, { content }, samples.post)
        assert.ok(Number.isSafeInteger(msg.id) && msg.id > 1)
        const rec: Row = [msg.id, cid, user.name, content]
        assert.deepEqual(row(msg), rec)
        rows.push(rec)
        const around = await call<Message[]>(
          user,
          path + '?around=' + msg.id + '&limit=25',
          undefined,
          samples.history
        )
        assert.deepEqual(around.filter(m => m.id === msg.id).map(row), [rec])
        assert.ok(
          around.every((m, k) => m.channel_id === cid && (k === 0 || m.id > around[k - 1].id))
        )
        const { items } = await call<Unreads>(user, '/unreads', undefined, samples.unreads)
        assert.ok(Array.isArray(items))
        pending.set(msg.id, now())
        const state = await call<Marker>(user, '/read', { scope, last_read: msg.id }, samples.read)
        assert.equal(state.scope, scope)
        assert.equal(state.last_read, msg.id)
        last.set(user.name, msg.id)
        if (j % 2) await roster(user, samples.members)
        else {
          const me = await call<{ username: string; servers: { name: string }[] }>(
            user,
            '/me',
            undefined,
            samples.me
          )
          assert.equal(me.username, user.name)
          assert.ok(me.servers.some(s => s.name === site))
        }
      }
    }

    try {
      const openedAt = now()
      await all(users.map(connect))
      const openWall = now() - openedAt
      assert.equal(samples.socket.length, n)
      const before = proc(pid),
        start = now()
      await all(sockets.map(work))
      const wall = now() - start
      const deadline = now() + 15000
      while (
        (samples.delivery.length < n * rows.length || samples.receipts.length < rows.length) &&
        now() < deadline &&
        !faults.length
      )
        await sleep(15)
      const after = proc(pid)
      report('metrics', {
        n,
        wall_ms: ms(wall),
        drained_ms: ms(now() - start),
        open_ms: ms(openWall),
        http_per_s: ms((n * rounds * 5 * 1000) / wall),
        writes_per_s: ms((n * rounds * 1000) / wall),
        cpu_s: ms(after.cpu - before.cpu),
        rss_MiB: ms(after.rss / 1048576),
        load: load(),
        ...Object.fromEntries(Object.entries(samples).map(([key, a]) => [key, stats(a)])),
      })
      await sleep(250)
    } finally {
      accepting = false
      sockets.forEach(({ ws }) => ws.close())
      for (let i = 0; i < 100 && sockets.some(s => s.ws.readyState !== WebSocket.CLOSED); i++)
        await sleep(20)
    }
    assert.deepEqual(faults, [])
    assert.equal(rows.length, n * rounds)
    assert.equal(new Set(rows.map(r => r[0])).size, rows.length)
    assert.equal(sent.size, rows.length)
    rows.sort((a, b) => a[0] - b[0])
    for (const s of sockets) {
      assert.equal(s.ws.readyState, WebSocket.CLOSED)
      assert.equal(s.messages.size, rows.length, s.user.name + ' delivery count')
      for (const r of rows) assert.deepEqual(s.messages.get(r[0]), r)
      assert.equal(s.pending.size, 0, s.user.name + ' missing read receipt')
    }
    assert.equal(samples.receipts.length, n * rounds)
    assert.equal(samples.delivery.length, n * n * rounds)
    report('verified', {
      n,
      writes: rows.length,
      unique_deliveries: samples.delivery.length,
      private_receipts: samples.receipts.length,
      closed: sockets.length,
    })
    return { n, cid, rows, last }
  }

  const stages: Stage[] = []
  const interrupt = () => running?.kill('SIGTERM')
  process.once('SIGTERM', interrupt)
  process.once('SIGINT', interrupt)
  try {
    report('run', {
      start: new Date().toISOString(),
      version,
      db: pg ? 'PostgreSQL' : 'SQLite',
      levels,
      rounds,
      bun: Bun.version,
      load: load(),
    })
    await serve(async pid => {
      for (const n of levels) {
        const data = await stage(n, pid)
        await audit(data, 'before')
        stages.push(data)
      }
    })
    await serve(async () => {
      for (const s of stages) await audit(s, 'after')
    })
    report('pass', { statuses, time: new Date().toISOString(), load: load() })
  } catch (e) {
    report('failure', { statuses, reason: String(e) })
    throw e
  } finally {
    process.off('SIGTERM', interrupt)
    process.off('SIGINT', interrupt)
  }
}

async function all(tasks: Promise<void>[]) {
  const results = await Promise.allSettled(tasks)
  const failures = results.filter(x => x.status === 'rejected')
  if (failures.length)
    throw Error(
      failures.length +
        ' clients failed: ' +
        failures
          .slice(0, 3)
          .map(x => String(x.reason))
          .join('\n')
    )
}

async function main() {
  const {
    values: { db, server },
  } = parseArgs({
    options: {
      db: { type: 'string', default: 'sqlite' },
      server: { type: 'string', default: 'target/debug/server' },
    },
  })
  if (db !== 'sqlite' && db !== 'postgres') {
    console.error('Usage: bun scripts/load/local.ts [--db sqlite|postgres] [--server PATH]')
    process.exit(2)
  }
  // Keep loopback requests direct even when shell proxy settings are present.
  for (const key of Object.keys(process.env))
    if (/^(https?|all)_proxy$/i.test(key)) delete process.env[key]
  const root = mkdtempSync(join(tmpdir(), 'rchat-scale-site.'))
  try {
    const run = (database: string) => check(resolve(server), root, database)
    if (db === 'postgres') await withPostgres(root, run)
    else await run(join(root, 'scratch.db'))
  } finally {
    rmSync(root, { recursive: true, force: true })
    console.log('Removed temporary server state')
  }
}

if (import.meta.main) await main()
