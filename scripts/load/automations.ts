import { baseUrl, channels, finish, header, json, log, pct, pool, req, sleep, stats } from './lib'

function count(name: string, fallback: number, min: number, max: number) {
  const value = Number(process.env['AUTOMATION_' + name] ?? fallback)
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw Error(`AUTOMATION_${name} must be an integer from ${min} to ${max}`)
  }
  return value
}

const phase = process.env.AUTOMATION_PHASE ?? 'queue'
const owner = count('USER', 0, 0, 4999)
const messages = count('MESSAGES', phase === 'press' ? 500 : 1000, 1, 100_000)
const rules = count('AUTOMATIONS', 1, 1, 100)
const senders = count('SENDERS', 200, 1, 500)
const concurrency = count(
  'CONC',
  phase === 'guards' ? 1000 : phase === 'press' ? 500 : 128,
  1,
  1000
)
const timeout = count('TIMEOUT', 120_000, 1000, 900_000)
const rate = count('RATE', phase === 'press' ? 500 : phase === 'guards' ? 1000 : 0, 0, 10000)
const server = process.env.AUTOMATION_SERVER ?? 'big'
const root = '/servers/' + encodeURIComponent(server)
const autos = root + '/automations'
const bases = [
  ...new Set((process.env.BASES ?? baseUrl()).split(',').map(b => b.trim().replace(/\/+$/, ''))),
]
if (!bases.includes(baseUrl()) || bases.includes(''))
  throw Error('BASES must include BASE and contain no empty entries')
const unique = 'load-' + crypto.randomUUID()
const cleanup: string[] = []
type Auto = { id: number; runs: number; status: string }

async function admin<T>(path: string, body?: unknown, method?: string) {
  for (let attempt = 0; ; attempt++) {
    const reply = await req(path, { i: owner, body, method })
    if (reply.status === 200) return json<T>(reply)
    if (reply.status !== 429 || attempt >= 3)
      throw Error(`${path} returned ${reply.status}: ${reply.text}`)
    const seconds = Number(reply.headers.get('retry-after') ?? 1)
    if (!Number.isFinite(seconds) || seconds < 0 || seconds > 30) throw Error('Invalid retry delay')
    await sleep(Math.max(100, seconds * 1000))
  }
}

async function create(path: string, body: unknown) {
  const { id } = await admin<{ id: number }>(path, body)
  if (!Number.isSafeInteger(id)) throw Error('No id on ' + path)
  cleanup.push(path + '/' + id)
  return id
}

async function exercise(label: string, path: string, body: (n: number) => unknown) {
  const samples: number[] = []
  const errors = new Map<string, number>()
  const start = performance.now()
  let launched = 0
  await pool(
    Array.from({ length: messages }, (_, n) => n),
    concurrency,
    async n => {
      const wait = rate && start + (n * 1000) / rate - performance.now()
      if (wait > 0) await sleep(wait)
      launched = performance.now() - start
      try {
        const r = await req(path, {
          i: 1000 + (n % senders),
          base: bases[n % bases.length],
          body: body(n),
        })
        if (r.status !== 200) throw Error(`${r.status} ${r.text.slice(0, 180)}`)
        if (phase === 'press' && json<{ kind: string }>(r).kind !== 'roles')
          throw Error('Unexpected panel feedback')
        samples.push(r.ms)
      } catch (e) {
        const key = String(e)
        errors.set(key, 1 + (errors.get(key) ?? 0))
      }
    }
  )
  const wall = performance.now() - start
  const failed = messages - samples.length
  log(
    stats(
      label,
      samples,
      `fail=${failed} target/s=${rate} issued/s=${(((messages - 1) * 1000) / launched).toFixed(1)} completed/s=${((samples.length * 1000) / wall).toFixed(1)} wall=${wall.toFixed(1)}ms`
    )
  )
  if (failed) throw Error(JSON.stringify([...errors].slice(0, 5)))
  return { start, p99: pct(samples, 99) }
}

async function verifyRuns(id: number) {
  let before: number | null = null
  let seen = 0
  do {
    const page: { runs: { outcome: string }[]; next: number | null } = await admin(
      `${autos}/${id}/runs` + (before === null ? '' : '?before=' + before)
    )
    for (const run of page.runs) {
      if (run.outcome !== 'ok') throw Error(`Automation ${id} recorded ${run.outcome}`)
      seen++
    }
    if (page.next !== null && (page.runs.length === 0 || seen >= messages))
      throw Error('Unexpected extra run page')
    before = page.next
  } while (before !== null)
  if (seen < Math.min(messages, 100) || seen > messages)
    throw Error(`Unexpected run history size ${seen} for ${messages} messages`)
}

async function queue(channel: number) {
  const created: number[] = []
  for (let n = 0; n < rules; n++) {
    created.push(
      await create(autos, {
        body: {
          name: unique + '-' + n,
          trigger: { type: 'message_sent', channels: { only: [{ channel }] } },
          actions: [{ aid: 'l', type: 'log', channel, content: 'metadata' }],
        },
      })
    )
  }
  const { start } = await exercise('messages', `/channels/${channel}/messages`, n => ({
    content: unique + '-' + n,
  }))
  const deadline = performance.now() + timeout
  for (;;) {
    const list = await admin<{ automations: Auto[] }>(autos)
    const runs = created.map(id => {
      const row = list.automations.find(a => a.id === id)
      if (
        !row ||
        row.status !== 'ok' ||
        !Number.isSafeInteger(row.runs) ||
        row.runs < 0 ||
        row.runs > messages
      )
        throw Error('Missing, paused or over-counted automation')
      return row.runs
    })
    const elapsed = performance.now() - start
    const complete = runs.every(n => n === messages)
    if (complete || performance.now() >= deadline) {
      const jobs = runs.reduce((a, b) => a + b, 0)
      log(
        `queue complete=${complete} runs=${runs.join(',')} wall=${elapsed.toFixed(1)}ms jobs/s=${((jobs * 1000) / elapsed).toFixed(1)} copies=${bases.length} average jobs/s/copy=${((jobs * 1000) / elapsed / bases.length).toFixed(1)}`
      )
      if (!complete) throw Error('Queue did not drain')
      for (const id of created) await verifyRuns(id)
      return
    }
    await sleep(100)
  }
}

async function guards(channel: number) {
  const path = `/channels/${channel}/messages`
  const send = (n: number) => ({ content: unique + '-' + n })
  const before = await exercise('baseline', path, send)
  for (let n = 0; n < 25; n++) {
    await create(autos, {
      body: {
        name: unique + '-' + n,
        trigger: { type: 'message_sent', channels: 'all', guard: true },
        conditions: [{ type: 'regex', patterns: ['filter' + n + 'x', 'filter' + n + 'y'] }],
        actions: [{ aid: 'b', type: 'block', message: 'Test guard' }],
      },
    })
  }
  for (const base of bases) {
    const probe = await req(path, { base, i: 1000, body: { content: 'filter24x' } })
    if (probe.status !== 400 || !probe.text.includes('Test guard'))
      throw Error(`Guard probe returned ${probe.status}: ${probe.text.slice(0, 200)}`)
  }
  const after = await exercise('25 guards', path, send)
  log(`p99 difference=${(after.p99 - before.p99).toFixed(1)}ms`)
}

async function press(channel: number) {
  const role = await create(root + '/roles', { name: unique, color: '#228855', perms: 0 })
  const id = await create(autos, {
    body: {
      name: unique,
      trigger: { type: 'component', panel: 'roles' },
      actions: [{ aid: 'p', type: 'post_panel', channel, text: unique }],
      kit: {
        kit: 'role_panel',
        mode: { kind: 'toggle' },
        roles: [{ role, label: 'Fans' }],
        style: 'buttons',
      },
    },
  })
  await admin(autos + '/' + id + '/post', undefined, 'POST')
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    const posts = await admin<{ id: number; content: string }[]>(`/channels/${channel}/messages`)
    const panel = posts.find(p => p.content === unique)
    if (panel) {
      await exercise('role panel', `/messages/${panel.id}/components/role-0`, () => ({
        values: [],
      }))
      return
    }
    await sleep(100)
  }
  throw Error('Panel was never posted')
}

async function waiting() {
  let cursor: string | null = null
  const seen = new Set<string>(),
    samples: number[] = []
  do {
    const r = await req(
      root + '/waiting?limit=50' + (cursor ? '&cursor=' + encodeURIComponent(cursor) : ''),
      { i: owner }
    )
    if (r.status !== 200) throw Error('Waiting list returned ' + r.status)
    const page = json<{ user: { username: string }; state: string }[]>(r)
    if (!page.length) throw Error('Empty page in waiting list')
    for (const row of page) {
      if (row.state !== 'pending' || seen.has(row.user.username))
        throw Error('Unexpected or duplicate waiting member')
      seen.add(row.user.username)
    }
    samples.push(r.ms)
    cursor = r.headers.get('x-next-cursor')
  } while (cursor)
  log(stats('waiting list', samples, `pending=${seen.size}`))
  if (seen.size !== 10000) throw Error('Expected 10,000 pending members')
}

async function main() {
  if (phase === 'waiting') return waiting()
  const [channel] = await channels(server, owner)
  if (!channel) throw Error('No channel in ' + server)
  if (phase === 'queue') return queue(channel)
  if (phase === 'guards') return guards(channel)
  if (phase === 'press') return press(channel)
  throw Error('Unknown AUTOMATION_PHASE: ' + phase)
}

header('automations ' + phase)
let code = 0
try {
  await main()
} catch (e) {
  log(String(e))
  code = 1
} finally {
  for (const path of cleanup.reverse()) {
    try {
      await admin(path, undefined, 'DELETE')
    } catch (e) {
      log('Cleanup failed: ' + String(e))
      code = 1
    }
  }
}
finish(code)
