import { getEventListeners } from 'node:events'
import { afterEach, beforeEach, expect, test } from 'bun:test'
import { combineSignals } from '../abort'
import { sendAudio } from '../api/transcription'
import { deviceTime } from '../platform/time'
import { approvedTranscriber, readAudioBytes, transcriptionOptions } from '../transcription'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const native = { any: AbortSignal.any, timeout: AbortSignal.timeout }
const fetchBefore = globalThis.fetch

beforeEach(() => {
  Object.assign(AbortSignal, { any: undefined })
})

afterEach(() => {
  Object.assign(AbortSignal, native)
  globalThis.fetch = fetchBefore
})

const listeners = (signal: AbortSignal) => getEventListeners(signal, 'abort').length

test('the first cancellation wins and releases all other signals on older WebViews', () => {
  const session = new AbortController()
  const job = new AbortController()
  const combined = combineSignals(session.signal, job.signal, job.signal)
  expect(listeners(session.signal)).toBe(1)
  const reason = new Error('cancelled')
  job.abort(reason)
  expect(combined.signal.reason).toBe(reason)
  expect(listeners(session.signal)).toBe(0)
  expect(listeners(job.signal)).toBe(0)
  session.abort()
  expect(combined.signal.reason).toBe(reason)
  expect(combineSignals(session.signal, job.signal).signal.reason).toBe(session.signal.reason)
})

test('the device deadline still gives TimeoutError without AbortSignal.timeout', async () => {
  Object.assign(AbortSignal, { timeout: undefined })
  const signal = deviceTime.deadline(0)
  expect(signal.aborted).toBe(false)
  await new Promise<void>(resolve => signal.addEventListener('abort', () => resolve()))
  expect(signal.reason.name).toBe('TimeoutError')
})

test('voice reads and successive transcription requests release their listeners when done', async () => {
  const account = testAccount('reader')
  const options = transcriptionOptions(account)
  const plan = options.state.get()
  const remote = {
    ...plan,
    prefs: { ...plan.prefs, provider: 'remote' as const, endpoint: 'https://speech.example/test' },
  }
  const call = new AbortController()
  const original = listeners(plan.signal)
  const transcribe = approvedTranscriber(remote, call.signal)
  let requests = 0
  Object.assign(globalThis, {
    fetch: async (_url: string, init: RequestInit) => {
      requests++
      return init.method === 'POST' ? Response.json({ text: 'done' }) : new Response('abc')
    },
  })
  const bytes = await readAudioBytes('blob:recording', call.signal)
  expect(bytes.byteLength).toBe(3)
  const samples = new Float32Array([0.1])
  for (let i = 0; i < 3; i++) {
    expect(await transcribe(samples, call.signal)).toBe('done')
    expect(listeners(call.signal)).toBe(0)
    expect(listeners(plan.signal)).toBe(original)
  }
  call.abort()
  await expect(transcribe(samples, call.signal)).rejects.toHaveProperty('name', 'AbortError')
  expect(requests).toBe(4)
})

test('audio reads and transcription uploads honor timeouts and user cancellation', async () => {
  const clock = testClock()
  const calls: AbortSignal[] = []
  Object.assign(globalThis, {
    fetch: (_url: string, init: RequestInit) =>
      new Promise<Response>((_, reject) => {
        const signal = init.signal!
        calls.push(signal)
        signal.addEventListener('abort', () => reject(signal.reason), { once: true })
      }),
  })
  const player = new AbortController()
  const first = readAudioBytes('blob:recording', player.signal)
  clock.advance(90_000)
  await expect(first).rejects.toThrow('Couldn’t read this audio')
  expect(calls[0].reason.name).toBe('TimeoutError')
  expect(listeners(player.signal)).toBe(0)
  const second = readAudioBytes('blob:recording', player.signal)
  player.abort()
  await expect(second).rejects.toHaveProperty('name', 'AbortError')
  expect(calls[1].reason).toBe(player.signal.reason)
  const call = new AbortController()
  const target = {
    endpoint: 'https://speech.example/test',
    endpointModel: 'speech',
    key: null,
    language: 'en',
  }
  const upload = sendAudio(target, new Blob(['audio']), call.signal)
  clock.advance(120_000)
  await expect(upload).rejects.toThrow('timed out')
  expect(calls[2].reason.name).toBe('TimeoutError')
  expect(listeners(call.signal)).toBe(0)
})
