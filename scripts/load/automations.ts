import { channels, finish, header, json, log, pool, req, sleep, stats } from './lib'

// Each case creates a temporary message trigger, sends a burst through the normal API,
// and waits for the job queue to account for every event. The timings include admission,
// queueing, guard evaluation and delivery.
const SERVER = process.env.AUTOMATION_SERVER ?? 'big'
const OWNER = Number(process.env.AUTOMATION_USER ?? 5)
const MESSAGES = Number(process.env.AUTOMATION_MESSAGES ?? 1000)
const AUTOMATIONS = Number(process.env.AUTOMATION_AUTOMATIONS ?? 1)
const SENDERS = Number(process.env.AUTOMATION_SENDERS ?? 20)
const TIMEOUT = Number(process.env.AUTOMATION_TIMEOUT ?? 120_000)
const CONC = Number(process.env.AUTOMATION_CONC ?? 32)

type Auto = { id: number; name: string; runs: number; status: string }
type Autos = { automations: Auto[] }

const check = (name: string, value: number, min: number, max: number) => {
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    console.error(`${name} must be an integer from ${min} to ${max}`)
    finish(2)
  }
}

check('AUTOMATION_MESSAGES', MESSAGES, 1, 100_000)
check('AUTOMATION_AUTOMATIONS', AUTOMATIONS, 1, 100)
check('AUTOMATION_SENDERS', SENDERS, 1, 500)
check('AUTOMATION_CONC', CONC, 1, 500)
check('AUTOMATION_TIMEOUT', TIMEOUT, 1_000, 900_000)

const unique = `${Date.now()}-${Math.random().toString(36).slice(2)}`

const list = async (): Promise<Autos> => {
  const reply = await req(`/servers/${encodeURIComponent(SERVER)}/automations`, { i: OWNER })
  if (reply.status !== 200)
    throw new Error(`listing automations returned ${reply.status}: ${reply.text}`)
  return json<Autos>(reply)
}

const create = async (channel: number, n: number): Promise<Auto> => {
  const name = `load-${unique}-${n}`
  const reply = await req(`/servers/${encodeURIComponent(SERVER)}/automations`, {
    i: OWNER,
    body: {
      body: {
        name,
        enabled: true,
        trigger: { type: 'message_sent', channels: { only: [{ channel }] } },
        conditions: [],
        actions: [{ aid: 'l', type: 'log', channel, content: 'load {content}' }],
      },
    },
  })
  if (reply.status !== 200)
    throw new Error(`creating automation returned ${reply.status}: ${reply.text}`)
  return json<Auto>(reply)
}

const remove = async (id: number) => {
  const reply = await req(`/servers/${encodeURIComponent(SERVER)}/automations/${id}`, {
    i: OWNER,
    method: 'DELETE',
  })
  if (reply.status !== 200) console.error(`deleting automation ${id} returned ${reply.status}`)
}

const send = async (channel: number, count: number) => {
  const start = performance.now()
  const samples: number[] = []
  let failures = 0
  await pool(
    Array.from({ length: count }, (_, n) => n),
    CONC,
    async n => {
      const reply = await req(`/channels/${channel}/messages`, {
        i: 1000 + (n % SENDERS),
        body: { content: `automation-load-${unique}-${n}` },
      })
      samples.push(reply.ms)
      if (reply.status !== 200) failures++
    }
  )
  return { samples, failures, wall: performance.now() - start }
}

const waitForRuns = async (ids: number[], wanted: number) => {
  const start = performance.now()
  let latest: Auto[] = []
  while (performance.now() - start < TIMEOUT) {
    latest = (await list()).automations.filter(a => ids.includes(a.id))
    if (latest.every(a => a.runs >= wanted))
      return { latest, waited: performance.now() - start, complete: true }
    await sleep(250)
  }
  return { latest, waited: performance.now() - start, complete: false }
}

header('automations')
const channel = (await channels(SERVER, OWNER))[0]
if (!channel) {
  console.error(`No channel found in ${SERVER}`)
  finish(2)
}

const created: number[] = []
try {
  const autos = await Promise.all(Array.from({ length: AUTOMATIONS }, (_, n) => create(channel, n)))
  created.push(...autos.map(a => a.id))
  const sent = await send(channel, MESSAGES)
  const done = await waitForRuns(created, MESSAGES)
  const rate = (MESSAGES * AUTOMATIONS) / (done.waited / 1000 || 1)
  log(
    `automation events: ${MESSAGES} messages x ${AUTOMATIONS} automations, ${stats('POST /channels/{id}/messages', sent.samples, `fail=${sent.failures} wall=${sent.wall.toFixed(0)}ms`)}`
  )
  log(
    `automation queue: complete=${done.complete} runs=${done.latest.map(a => a.runs).join(',')} wait=${done.waited.toFixed(0)}ms rate=${rate.toFixed(1)}/s slowest=${JSON.stringify(done.latest[0] ?? null)}`
  )
  if (!done.complete || sent.failures > 0) finish(1)
} finally {
  await Promise.all(created.map(remove))
}

finish()
