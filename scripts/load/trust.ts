// Proof of work under load: CLIENTS clients each solve a challenge, redeem it for a token and make
// REQUESTS gated reads. With BASES (several copies sharing one Redis) the reads spread over the
// copies and the token's shared count is checked against what was spent. With proof of work off the
// same reads run without tokens, for the gate's overhead.
import { randomBytes } from 'node:crypto'

import { solve, wire } from '../pow/solve.mjs'
import { baseUrl, finish, header, load, log, pct, pool, stats } from './lib'

const CLIENTS = Number(process.env.CLIENTS ?? 2000)
const REQUESTS = Number(process.env.REQUESTS ?? 100)
const CONC = Number(process.env.CONC ?? 200)
// A cheap public read with no limiter of its own, so refusals come only from the gate.
const READ = process.env.READ ?? '/api/v1/report_forms'
const bases = (process.env.BASES ?? baseUrl()).split(',').map(b => b.replace(/\/+$/, ''))

type Client = { id: string; ip: string; token?: string }

const ipOf = (i: number) => `10.${(i >> 16) & 255}.${(i >> 8) & 255}.${i & 255}`
const headersOf = (c: Client): Record<string, string> => ({
  'Content-Type': 'application/json',
  'X-Forwarded-For': c.ip,
  'X-Trust-Client': c.id,
  ...(c.token ? { 'X-Trust-Token': c.token } : {}),
})

let failures = 0
let serverErrors = 0
let gateOff = false
const errorBodies = new Set<string>()
const statuses = new Map<string, number>()
const count = (status: number, what: string) => {
  if (status >= 500) serverErrors += 1
  const key = `${what} ${status}`
  statuses.set(key, (statuses.get(key) ?? 0) + 1)
}

async function redeem(c: Client, base: string, solveMs: number[], roundMs: number[]) {
  const began = performance.now()
  const asked = await fetch(`${base}/api/v1/pow/challenge`, {
    method: 'POST',
    headers: headersOf(c),
    body: '{}',
  })
  count(asked.status, 'challenge')
  if (asked.status === 404) {
    gateOff = true
    await asked.arrayBuffer()
    return
  }
  if (!asked.ok) {
    failures += 1
    return
  }
  const challenge = (await asked.json()) as { challenge: string; k: number; target: string }
  const askedMs = performance.now() - began
  const solving = performance.now()
  const nonces = wire(solve(challenge.challenge, challenge.k, BigInt(challenge.target)))
  solveMs.push(performance.now() - solving)
  const trading = performance.now()
  const issued = await fetch(`${base}/api/v1/pow/token`, {
    method: 'POST',
    headers: headersOf(c),
    body: JSON.stringify({ challenge: challenge.challenge, nonces }),
  })
  count(issued.status, 'token')
  if (!issued.ok) {
    failures += 1
    return
  }
  c.token = ((await issued.json()) as { token: string }).token
  roundMs.push(askedMs + performance.now() - trading)
}

header('trust.ts')
log(`clients=${CLIENTS} requests=${REQUESTS} conc=${CONC} read=${READ} copies=${bases.length}`)
const clients: Client[] = Array.from({ length: CLIENTS }, (_, i) => ({
  id: randomBytes(16).toString('base64url'),
  ip: ipOf(i + 1),
}))

const solveMs: number[] = []
const roundMs: number[] = []
const redeemBegan = performance.now()
await pool(clients, CONC, async (c, k) => redeem(c, bases[k % bases.length], solveMs, roundMs))
const redeemSeconds = (performance.now() - redeemBegan) / 1000
log(stats('solve (client)', solveMs))
log(stats('challenge and token (server, without the solve)', roundMs))
log(
  `redeemed ${roundMs.length} in ${redeemSeconds.toFixed(1)}s: ${(roundMs.length / redeemSeconds).toFixed(0)} a second, ${failures} refused ${load()}`
)

const readMs: number[] = []
let refused = 0
const readBegan = performance.now()
const work = clients
  .filter(c => gateOff || c.token)
  .flatMap(c => Array.from({ length: REQUESTS }, () => c))
await pool(work, CONC, async (c, k) => {
  const began = performance.now()
  const res = await fetch(bases[k % bases.length] + READ, { headers: headersOf(c) })
  readMs.push(performance.now() - began)
  count(res.status, 'read')
  if (res.status === 429 && res.headers.has('x-trust-required')) refused += 1
  const body = await res.text()
  if (res.status >= 500 && !errorBodies.has(body)) errorBodies.add(body)
})
const readSeconds = (performance.now() - readBegan) / 1000
log(stats('gated read', readMs, `${(readMs.length / readSeconds).toFixed(0)}/s refused=${refused}`))

if (gateOff) log('proof of work is off: reads ran without tokens')
const sample = clients.filter(c => c.token).slice(0, 50)
if (sample.length) {
  // A copy settles a token's shared count when it flushes its own spending, so the first copy
  // spends one more unit after every copy has flushed, then reads the count it settled.
  const pause = () => new Promise(resolve => setTimeout(resolve, 2500))
  await pause()
  for (const c of sample) {
    const res = await fetch(bases[0] + READ, { headers: headersOf(c) })
    count(res.status, 'read')
    await res.arrayBuffer()
  }
  await pause()
  const spent: number[] = []
  for (const c of sample) {
    const res = await fetch(`${bases[0]}/api/v1/pow/status`, { headers: headersOf(c) })
    count(res.status, 'status')
    if (!res.ok) continue
    const body = (await res.json()) as { token: { remaining?: number } | null }
    const budget = Number(process.env.BUDGET ?? 3000)
    if (body.token?.remaining !== undefined) spent.push(budget - body.token.remaining)
  }
  if (spent.length)
    log(
      `units spent per token after the copies flushed: p50=${pct(spent, 50)} min=${Math.min(...spent)} max=${Math.max(...spent)} (each made ${REQUESTS + 1} reads)`
    )
}
log(
  `answers: ${[...statuses]
    .sort()
    .map(([k, n]) => `${k}=${n}`)
    .join(' ')}`
)
log(`5xx answers: ${serverErrors}`)
for (const body of errorBodies) log(`5xx body: ${body.slice(0, 300)}`)
finish(serverErrors ? 1 : 0)
