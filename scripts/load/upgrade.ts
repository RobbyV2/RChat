import { SQL, type Subprocess } from 'bun'
import { Database } from 'bun:sqlite'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { loadClient } from './pow'

const USAGE =
  'Usage: bun scripts/load/upgrade.ts --old <bin> --new <bin> --db sqlite|postgres [--pg-url <url>] [--rolling] [--check <file.sql>] [--wait <seconds>]'
const PASSWORD = 'upgrade-pass-1'

const bare = (sql: string) =>
  sql.replace(/'(?:[^']|'')*'|"(?:[^"]|"")*"|--[^\n]*|\/\*[\s\S]*?\*\//g, ' ')

export function splitStatements(sql: string) {
  return sql
    .split('\n')
    .filter(line => !line.trim().startsWith('--'))
    .join('\n')
    .split(/;[ \t]*(?:--[^\n]*)?$/m)
    .map(s => s.trim())
    .filter(s => bare(s).trim())
}

export const multiStatements = (statements: string[]) =>
  statements.filter(s => bare(s).includes(';'))

export const truthy = (value: unknown) =>
  value === true ||
  value === 1 ||
  value === 1n ||
  value === 't' ||
  value === 'true' ||
  value === '1'

export type Checked = { sql: string; rows: unknown[][] }

export function failures(results: Checked[]) {
  return results.flatMap(({ sql, rows }) => {
    if (!rows.length) return [`${sql}: no rows`]
    return rows.flatMap((row, k) =>
      truthy(row[0]) ? [] : [`${sql}: row ${k + 1} is ${JSON.stringify(row.map(String))}`]
    )
  })
}

const sleep = (ms: number) => new Promise<void>(r => setTimeout(r, ms))

// `--wait`: whole seconds from 0 to 86400, 0 when it is not given. `null` for anything else.
export const waitSeconds = (raw: string | undefined) => {
  if (raw === undefined) return 0
  const seconds = /^\d+$/.test(raw) ? Number(raw) : -1
  return seconds >= 0 && seconds <= 86_400 ? seconds : null
}

// Runs `check` every second until nothing fails or `waitMs` has passed. The last results.
export async function checkUntil(
  check: () => Promise<Checked[]>,
  waitMs: number,
  pause: (ms: number) => Promise<void> = sleep,
  now: () => number = Date.now
) {
  const until = now() + waitMs
  for (;;) {
    const results = await check()
    if (!failures(results).length || now() >= until) return results
    await pause(1000)
  }
}

const freePort = () =>
  new Promise<number>((resolve, reject) => {
    const srv = createServer()
    srv.once('error', reject)
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      srv.close(() => resolve(port))
    })
  })

type Server = { proc: Subprocess; logs: string[] }
const alive = (proc: Subprocess) => proc.exitCode === null && proc.signalCode === null

// A migration can add columns returned by prepared queries on the running copy.
export const rollingSource = (target: string) => {
  const url = new URL(target)
  url.searchParams.set('statement-cache-capacity', '0')
  return url.toString()
}

function tail(logs: string[]) {
  return logs
    .map(path => {
      const text = (() => {
        try {
          return readFileSync(path, 'utf8')
        } catch {
          return ''
        }
      })()
      return `--- ${path}\n${text.split('\n').slice(-30).join('\n')}`
    })
    .join('\n')
}

// The API base of the server at `base` from its discovery document: `/api/v1` when it lists v1,
// else `/api` (builds from before API versions).
export const apiBaseOf = (base: string, doc: unknown) => {
  const versions: unknown = (doc as { api_versions?: unknown } | null)?.api_versions
  return base + (Array.isArray(versions) && versions.includes('v1') ? '/api/v1' : '/api')
}

const apiOf = async (base: string) =>
  apiBaseOf(base, await (await fetch(base + '/api/instance')).json())

async function send(api: string, path: string, token?: string, body?: unknown, method?: string) {
  const headers: Record<string, string> = {}
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  const instance = new URL(api)
  return loadClient(instance.origin, token).send(
    instance.pathname + path,
    {
      method: method ?? (body !== undefined ? 'POST' : 'GET'),
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    },
    body
  )
}

async function call<T>(api: string, path: string, token?: string, body?: unknown, method?: string) {
  const r = await send(api, path, token, body, method)
  const text = await r.text()
  if (!r.ok) throw new Error(`${path}: ${r.status} ${text.slice(0, 200)}`)
  return JSON.parse(text) as T
}

// The first value `get` gives within 30 s, polled every quarter second.
async function poll<T>(get: () => Promise<T | undefined>) {
  const until = Date.now() + 30_000
  for (;;) {
    const got = await get()
    if (got !== undefined || Date.now() >= until) return got
    await sleep(250)
  }
}

function expect(ok: boolean, what: string) {
  if (!ok) throw new Error(what)
}

type Auth = { token: string }
type Msg = { id: number; content: string }
type Seeded = { alice: string; bob: string; channel: number; root: number; dm: number }

export async function seed(api: string): Promise<Seeded> {
  const register = (username: string) =>
    call<Auth>(api, '/auth/register', undefined, {
      username,
      password: PASSWORD,
      avatar_kind: 'identicon',
    })
  const alice = (await register('alice')).token
  const bob = (await register('bob')).token
  await call(api, '/servers', alice, { name: 'upgrade' })
  const channel = (
    await call<{ id: number }>(api, '/servers/upgrade/channels', alice, { name: 'notes' })
  ).id
  await call(api, '/servers/upgrade/join', bob, {})
  const root = (
    await call<Msg>(api, `/channels/${channel}/messages`, alice, { content: 'upgrade root' })
  ).id
  await call(api, `/channels/${channel}/messages`, bob, { content: 'upgrade second' })
  await call(api, `/messages/${root}/thread`, bob, { content: 'upgrade thread reply' })
  const dm = (await call<{ id: number }>(api, '/dms', alice, { username: 'bob' })).id
  await call(api, `/dms/${dm}/messages`, alice, { content: 'upgrade dm' })
  await call(api, `/dms/${dm}/messages`, bob, { content: 'upgrade dm reply' })
  return { alice, bob, channel, root, dm }
}

export async function readBack(api: string, s: Seeded) {
  const ready = await call<{ ok: boolean }>(api, '/ready')
  expect(ready.ok, '/ready is not ok')
  const me = await call<{ username: string; servers: { name: string }[] }>(api, '/me', s.alice)
  expect(me.username === 'alice', `/me is ${me.username}`)
  expect(
    me.servers.some(server => server.name === 'upgrade'),
    '/me lacks the upgrade server'
  )
  const has = (msgs: Msg[], ...want: string[]) => want.every(w => msgs.some(m => m.content === w))
  const history = await call<Msg[]>(api, `/channels/${s.channel}/messages`, s.alice)
  expect(has(history, 'upgrade root', 'upgrade second'), 'channel history lost messages')
  const thread = await call<Msg[]>(api, `/messages/${s.root}/thread`, s.alice)
  expect(has(thread, 'upgrade thread reply'), 'the thread reply is missing')
  const dm = await call<Msg[]>(api, `/dms/${s.dm}/messages`, s.bob)
  expect(has(dm, 'upgrade dm', 'upgrade dm reply'), 'DM history lost messages')
  await call<Auth>(api, '/auth/login', undefined, { username: 'bob', password: PASSWORD })
}

async function overlap(source: string, next: string, s: Seeded) {
  const path = `/channels/${s.channel}/messages`
  for (const [writer, reader] of [
    [source, next],
    [next, source],
  ]) {
    const sent = await call<Msg>(writer, path, s.alice, { content: 'during the upgrade' })
    const seen = await call<Msg[]>(reader, path, s.bob)
    expect(
      seen.some(m => m.id === sent.id),
      'the other server missed a message during the upgrade'
    )
  }
  const { token } = await call<Auth>(source, '/auth/register', undefined, {
    username: 'dana',
    password: PASSWORD,
    avatar_kind: 'identicon',
  })
  const me = await call<{ username: string }>(next, '/me', token)
  expect(
    me.username === 'dana',
    'the new copy did not recognize an account created during the upgrade'
  )
}

// Onboarding and a role panel set up on the upgraded server: a member from before keeps talking,
// one who joins now waits until a moderator lets them in, and a press on the panel gives its role.
export async function community(api: string, s: Seeded) {
  await call(
    api,
    '/servers/upgrade/onboarding',
    s.alice,
    { enabled: true, requirements: { approval: true } },
    'PUT'
  )
  const carol = (
    await call<Auth>(api, '/auth/register', undefined, {
      username: 'carol',
      password: PASSWORD,
      avatar_kind: 'identicon',
    })
  ).token
  const joined = await call<{ gate?: { state?: string } }>(api, '/servers/upgrade/join', carol, {})
  expect(joined.gate?.state === 'pending', `a new member is ${JSON.stringify(joined.gate)}`)
  const early = await send(api, `/channels/${s.channel}/messages`, carol, { content: 'too early' })
  expect(!early.ok, 'a member waiting to be let in posted')
  await call(api, `/channels/${s.channel}/messages`, s.bob, { content: 'upgrade still here' })
  await call(api, '/servers/upgrade/waiting/carol/admit', s.alice, {})
  await call(api, `/channels/${s.channel}/messages`, carol, { content: 'upgrade let in' })
  const fans = await call<{ id: number }>(api, '/servers/upgrade/roles', s.alice, {
    name: 'Fans',
    color: '#1565c0',
    perms: 0,
  })
  const panel = await call<{ id: number }>(api, '/servers/upgrade/automations', s.alice, {
    body: {
      name: 'Roles',
      trigger: { type: 'component', panel: 'roles' },
      actions: [{ aid: 'p', type: 'post_panel', channel: s.channel, text: 'upgrade panel' }],
      kit: {
        kit: 'role_panel',
        mode: { kind: 'toggle' },
        roles: [{ role: fans.id, label: 'Fans' }],
        style: 'buttons',
      },
    },
  })
  await call(api, `/servers/upgrade/automations/${panel.id}/post`, s.alice, {})
  const posted = await poll(async () =>
    (await call<Msg[]>(api, `/channels/${s.channel}/messages`, s.bob)).find(
      m => m.content.replaceAll('\u2060', '') === 'upgrade panel'
    )
  )
  expect(!!posted, 'the role panel was not posted')
  await call(api, `/messages/${posted?.id}/components/role-0`, s.bob, { values: [] })
  const given = await poll(async () => {
    const [bob] = await call<{ role_ids: number[] }[]>(
      api,
      '/servers/upgrade/members?usernames=bob',
      s.alice
    )
    return bob?.role_ids.includes(fans.id) ? true : undefined
  })
  expect(!!given, 'the press on the role panel gave no role')

  const notes = '/servers/upgrade/members/bob/notes'
  const note = await call<{ id: number }>(api, notes, s.alice, { note: 'upgrade note' })
  const staff = await call<{ id: number; note: string }[]>(api, notes, s.alice)
  expect(
    staff.some(row => row.id === note.id && row.note === 'upgrade note'),
    'missing staff note'
  )
  expect((await send(api, notes, carol)).status === 403, 'a regular member could read staff notes')
  await call(api, `${notes}/${note.id}`, s.alice, undefined, 'DELETE')
  expect(!(await call<unknown[]>(api, notes, s.alice)).length, 'deleted note still listed')

  const levels = await call<{ id: number }>(api, '/servers/upgrade/automations', s.alice, {
    body: {
      name: 'Upgrade levels',
      trigger: { type: 'message_sent', channels: 'all' },
      actions: [{ aid: 'add', type: 'counter_add', name: 'xp', amount: { fixed: 15 } }],
    },
  })
  expect(!!levels.id, 'levels automation was not saved')
  await call(api, `/channels/${s.channel}/messages`, s.bob, { content: 'earned XP' })
  const board = '/servers/upgrade/leaderboard'
  type Standings = { entries: { username: string; value: number }[] }
  const earned = await poll(async () =>
    (await call<Standings>(api, board, carol)).entries.find(row => row.username === 'bob')
  )
  expect(earned?.value === 15, 'missing experience after upgrading')
  await call(api, board + '/hidden', s.bob, { hidden: true }, 'PUT')
  expect(
    !(await call<Standings>(api, board, carol)).entries.some(row => row.username === 'bob'),
    'a hidden counter appeared on the leaderboard'
  )

  // A member from each side of the upgrade enters. Both rounds must use the upgraded tables.
  const giveaway = await call<{ id: number }>(api, '/servers/upgrade/automations', s.alice, {
    body: {
      name: 'Upgrade draw',
      trigger: { type: 'component', panel: 'giveaway' },
      actions: [{ aid: 'draw', type: 'post_giveaway' }],
      kit: {
        kit: 'giveaway',
        prize: 'upgrade prize',
        winners: 1,
        ends_at: Math.floor(Date.now() / 1000) + 3600,
        channel: s.channel,
      },
    },
  })
  await call(api, `/servers/upgrade/automations/${giveaway.id}/post`, s.alice, {})
  const post = await poll(async () =>
    (await call<Msg[]>(api, `/channels/${s.channel}/messages`, s.bob)).find(m =>
      m.content.includes('upgrade prize')
    )
  )
  if (!post) throw new Error('the giveaway was not posted')
  const path = `/messages/${post.id}`
  for (const token of [s.bob, carol])
    await call(api, path + '/components/giveaway_enter', token, { values: [] })
  type Draw = { count: number; closed: boolean; round: number; seed: string; winners: string[] }
  const draw = async (round: number) => {
    await call(api, path + '/giveaway/' + (round === 1 ? 'end' : 'reroll'), s.alice, {})
    const result = await poll(async () => {
      const current = await call<Draw>(api, path + '/giveaway', carol)
      return current.round === round ? current : undefined
    })
    if (!result) throw new Error(`missing draw ${round}`)
    expect(result.closed && result.count === 2, 'draw lost entrants')
    expect(/^[a-f0-9]{64}$/.test(result.seed), 'draw omitted its seed')
    expect(
      result.winners.length === 1 && ['bob', 'carol'].includes(result.winners[0]),
      'draw selected an invalid winner'
    )
    return result.winners[0]
  }
  const winner = await draw(1)
  expect((await draw(2)) !== winner, 'reroll selected the first winner again')
}

async function runCheck(db: 'sqlite' | 'postgres', target: string, statements: string[]) {
  const results: Checked[] = []
  if (db === 'sqlite') {
    const conn = new Database(target)
    for (const sql of statements)
      results.push({ sql, rows: conn.query(sql).values() as unknown[][] })
    conn.close()
  } else {
    const conn = new SQL(target)
    try {
      for (const sql of statements) {
        const rows = (await conn.unsafe(sql).values()) as unknown[][]
        if (Array.isArray(rows[0]?.[0]))
          throw new Error(`${sql}: nested rows (more than one statement or an array first column)`)
        results.push({ sql, rows })
      }
    } finally {
      await conn.close()
    }
  }
  return results
}

async function main() {
  const { values } = parseArgs({
    options: {
      old: { type: 'string' },
      new: { type: 'string' },
      db: { type: 'string' },
      'pg-url': { type: 'string' },
      rolling: { type: 'boolean' },
      check: { type: 'string' },
      wait: { type: 'string' },
    },
  })
  const { old: oldBin, new: newBin, db, 'pg-url': pgUrl, check, rolling } = values
  const wait = waitSeconds(values.wait)
  if (
    !oldBin ||
    !newBin ||
    wait === null ||
    (db !== 'sqlite' && db !== 'postgres') ||
    (db === 'postgres' && !pgUrl) ||
    (rolling && db !== 'postgres')
  ) {
    console.error(USAGE)
    process.exit(2)
  }
  const statements = check ? splitStatements(readFileSync(check, 'utf8')) : []
  const multi = multiStatements(statements)
  if (multi.length) {
    for (const sql of multi) console.error(`Check file: one statement per chunk: ${sql}`)
    process.exit(2)
  }
  const dir = mkdtempSync(join(tmpdir(), 'rchat-upgrade-'))
  const scratch = `rchat_upgrade_${process.pid}_${Date.now()}`
  const admin = db === 'postgres' && pgUrl ? new SQL(pgUrl) : null
  let target = join(dir, 'rchat.db')
  if (admin && pgUrl) {
    const url = new URL(pgUrl)
    url.pathname = '/' + scratch
    target = url.toString()
  }
  const servers: Server[] = []
  const launch = async (bin: string, label: string, database: string, args: string[] = []) => {
    const port = await freePort()
    const base = `http://127.0.0.1:${port}`
    const logs = [join(dir, `${label}.out.log`), join(dir, `${label}.err.log`)]
    const proc = Bun.spawn([bin.includes('/') ? resolve(bin) : bin, ...args], {
      cwd: dir,
      env: {
        DATABASE_URL: database,
        HOST: '127.0.0.1',
        SERVER_PORT: String(port),
        PORT: String(await freePort()),
        APP_MODE: 'api-only',
        RUST_LOG: 'warn',
      },
      stdout: Bun.file(logs[0]),
      stderr: Bun.file(logs[1]),
    })
    const server = { proc, logs, base }
    servers.push(server)
    return server
  }
  const start = async (bin: string, label: string, database = target) => {
    const server = await launch(bin, label, database)
    const { proc, logs, base } = server
    const until = Date.now() + 180_000
    while (Date.now() < until) {
      if (!alive(proc))
        throw new Error(`${label} exited with ${proc.exitCode ?? proc.signalCode}\n${tail(logs)}`)
      const r = await fetch(base + '/api/ready').catch(() => null)
      if (r?.status === 200) return server
      await sleep(250)
    }
    throw new Error(`${label} was not ready within 180s\n${tail(logs)}`)
  }
  const stop = async ({ proc }: Server) => {
    proc.kill('SIGTERM')
    const exited = await Promise.race([proc.exited, sleep(30_000).then(() => null)])
    if (exited === null) {
      proc.kill('SIGKILL')
      await proc.exited
    }
  }
  let code = 0
  try {
    if (admin) await admin.unsafe(`CREATE DATABASE ${scratch}`)
    const old = await start(oldBin, 'old', rolling ? rollingSource(target) : target)
    const source = await apiOf(old.base)
    const seeded = await seed(source)
    if (rolling) {
      const migration = await launch(newBin, 'migrate', target, ['db', 'migrate'])
      const result = await Promise.race([migration.proc.exited, sleep(180_000).then(() => null)])
      if (result !== 0)
        throw new Error(
          `db migrate ${result === null ? 'timed out' : 'failed'}\n${tail(migration.logs)}`
        )
    } else await stop(old)
    const first = await start(newBin, 'new-1')
    if (rolling) {
      await overlap(source, await apiOf(first.base), seeded)
      await stop(old)
    }
    await stop(first)
    const second = await start(newBin, 'new-2')
    const current = await apiOf(second.base)
    await readBack(current, seeded)
    const results = wait
      ? await checkUntil(() => runCheck(db, target, statements), wait * 1000)
      : await runCheck(db, target, statements)
    await community(current, seeded)
    await stop(second)
    if (check) {
      for (const { sql, rows } of results)
        console.log(`${sql}\n  -> ${JSON.stringify(rows.map(r => r.map(String)))}`)
      const failed = failures(results)
      if (failed.length) throw new Error('Check failed:\n' + failed.join('\n'))
    }
    console.log(
      `upgrade ok: db=${db}${rolling ? ' rolling' : ''} old=${oldBin} new=${newBin}${check ? ` check=${check}` : ''}`
    )
  } catch (e) {
    console.error(String(e instanceof Error ? e.message : e))
    console.error(`Logs: ${dir}`)
    code = 1
  } finally {
    for (const server of servers) if (alive(server.proc)) await stop(server)
    if (admin) {
      await admin.unsafe(`DROP DATABASE IF EXISTS ${scratch} WITH (FORCE)`).catch(() => null)
      await admin.close()
    }
    if (!code) rmSync(dir, { recursive: true, force: true })
  }
  process.exit(code)
}

if (import.meta.main) await main()
