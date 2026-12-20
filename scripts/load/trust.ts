// Proof of work under load: CLIENTS clients each solve a challenge, redeem it for a token and make
// REQUESTS gated reads. With BASES (several copies sharing one Redis) the reads spread over the
// copies and the token's shared count is checked against what was spent. With proof of work off the
// same reads run without tokens, for the gate's overhead.
import { randomBytes } from 'node:crypto'

import { solve, wire } from '../pow/solve.mjs'
import { baseUrl, finish, header, load, log, pct, pool, sleep, stats } from './lib'

const FROM = Number(process.env.FROM ?? 1)
const REDEEM_AT = Number(process.env.REDEEM_AT ?? 0)
const CLIENTS = Number(process.env.CLIENTS ?? 2000)
const REQUESTS = Number(process.env.REQUESTS ?? 100)
const CONC = Number(process.env.CONC ?? 200)
// This route has no limiter of its own. A guest pays at the gate before it answers 401.
const READ = process.env.READ ?? '/api/v1/report_forms'
const bases = (process.env.BASES ?? baseUrl()).split(',').map(b => b.replace(/\/+$/, ''))

type Client = { id: string; ip: string; token?: string }
type Solution = { c: Client; base: string; body: string }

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

const ready: Solution[] = []
const solveMs: number[] = []
const roundMs: number[] = []

async function prepare(c: Client, base: string) {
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
    await asked.arrayBuffer()
    failures += 1
    return
  }
  const challenge = (await asked.json()) as { challenge: string; k: number; target: string }
  const askedMs = performance.now() - began
  const solving = performance.now()
  const nonces = wire(solve(challenge.challenge, challenge.k, BigInt(challenge.target)))
  solveMs.push(performance.now() - solving)
  const order = { c, base, body: JSON.stringify({ challenge: challenge.challenge, nonces }) }
  if (REDEEM_AT) ready.push(order)
  else await redeem(order, askedMs)
}

async function redeem({ c, base, body }: Solution, askedMs: number) {
  const trading = performance.now()
  const issued = await fetch(`${base}/api/v1/pow/token`, {
    method: 'POST',
    headers: headersOf(c),
    body,
  })
  count(issued.status, 'token')
  if (!issued.ok) {
    await issued.arrayBuffer()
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
  ip: ipOf(i + FROM),
}))

let redeemBegan = performance.now()
await pool(clients, CONC, (c, k) => prepare(c, bases[k % bases.length]))
if (REDEEM_AT) {
  // Several processes can prepare independently, then time just the token endpoint together.
  const wait = REDEEM_AT - Date.now()
  if (wait < 0 || ready.length !== CLIENTS) {
    log(`missed start or refused challenge: ${ready.length}/${CLIENTS} ready, ${wait}ms left`)
    finish(1)
  }
  await sleep(wait)
  redeemBegan = performance.now()
  await pool(ready, CONC, order => redeem(order, 0))
  log(`token window: start=${REDEEM_AT} end=${Date.now()}`)
}
const redeemSeconds = (performance.now() - redeemBegan) / 1000
log(stats('solve (client)', solveMs))
log(stats(REDEEM_AT ? 'token only' : 'challenge and token (server, without the solve)', roundMs))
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
if (sample.length && REQUESTS > 0) {
  // Query status without charging the token again on the copy answering the request.
  if (bases.length > 1) await sleep(2500)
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
      `units spent per token after the copies flushed: p50=${pct(spent, 50)} min=${Math.min(...spent)} max=${Math.max(...spent)} (each made ${REQUESTS} reads)`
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
finish(serverErrors || failures ? 1 : 0)
