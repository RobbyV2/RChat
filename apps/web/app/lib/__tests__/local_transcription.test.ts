import 'fake-indexeddb/auto'
import { afterEach, expect, test } from 'bun:test'
import { deleteDB, openDB } from 'idb'
import { whisperAsset } from '../api/local_model'
import { digestHex } from '../sha256'
import {
  hasLocalModel,
  LOCAL_MODELS,
  localTranscribe,
  prepareLocalModel,
  removeLocalModel,
} from '../transcription/local'
import type { Job, Reply } from '../transcription/local.worker'
import { cachedModel, ensureModel, modelReader } from '../transcription/local_cache'
import { localModel, type LocalModel } from '../transcription/local_models'
import { testClock } from './helpers/test_clock'

const [tiny, base] = LOCAL_MODELS
const globals = globalThis as unknown as Record<string, unknown>
const original = { Worker: globals.Worker, fetch: globals.fetch }
const workers: TestWorker[] = []

class TestWorker {
  jobs: Job[] = []
  terminated = false
  onmessage?: (event: { data: Reply }) => void
  onerror?: () => void
  constructor() {
    workers.push(this)
  }
  postMessage(job: Job, transfer: Transferable[]) {
    this.jobs.push(structuredClone(job, { transfer }))
  }
  terminate() {
    this.terminated = true
  }
}

afterEach(async () => {
  Object.assign(globals, original)
  for (const model of LOCAL_MODELS) await removeLocalModel(model.id)
  workers.length = 0
  await deleteDB('rchat-whisper')
})

test('a public download can only request pinned model files without credentials, body or referrer', async () => {
  const calls: { url: string; init: RequestInit }[] = []
  globals.fetch = async (url: string, init: RequestInit) => {
    calls.push({ url, init })
    return new Response()
  }
  await expect(whisperAsset('https://example.org', 'config.json')).rejects.toThrow()
  await expect(whisperAsset(tiny.id, '../../other')).rejects.toThrow()
  expect(calls).toHaveLength(0)
  expect([tiny.bytes, base.bytes]).toEqual([43_622_127, 79_677_901])
  for (const { id } of LOCAL_MODELS) {
    const { files, revision } = localModel(id)
    expect(revision).toMatch(/^[a-f\d]{40}$/)
    expect(files).toHaveLength(7)
    for (const { path, sha256 } of files) {
      expect(sha256).toMatch(/^[a-f\d]{64}$/)
      await whisperAsset(id, path)
      expect(calls.pop()).toEqual({
        url: `https://huggingface.co/${id}/resolve/${revision}/${path}`,
        init: {
          credentials: 'omit',
          cache: 'no-store',
          referrerPolicy: 'no-referrer',
          signal: expect.any(AbortSignal),
        },
      })
    }
  }
})

const small: LocalModel = {
  ...localModel(tiny.id),
  files: ['first', 'second'].map(path => ({
    path,
    bytes: path.length,
    sha256: digestHex(new TextEncoder().encode(path)),
  })),
  bytes: 11,
}

test('consent gates the entire download, and a complete persistent cache never downloads again', async () => {
  let calls = 0
  const request = async (_id: string, path: string) => {
    calls++
    return new Response(path)
  }
  const progress: number[] = []
  const ensure = (allow: boolean) => ensureModel(small, allow, p => progress.push(p), request)
  await expect(ensure(false)).rejects.toThrow('Download')
  expect(calls).toBe(0)
  await ensure(true)
  expect(await cachedModel(small)).toBe(true)
  await ensure(false)
  await ensure(true)
  expect(calls).toBe(2)
  expect(progress).toEqual([5 / 11, 1])
  const read = modelReader(small)
  expect(await (await read(`/models/${small.id}/second`)).text()).toBe('second')
  expect((await read('https://example.org/first')).status).toBe(404)
  expect((await read(`/models/${small.id}/extra`)).status).toBe(404)
  await removeLocalModel(base.id)
  expect(await cachedModel(small)).toBe(true)
  await removeLocalModel(tiny.id)
  expect(await cachedModel(small)).toBe(false)
})

test('short, oversized, changed and unavailable files cannot install even part of a model', async () => {
  for (const bad of ['short', 'too long', 'tamper', null]) {
    const request = async (_id: string, path: string) => {
      if (path === 'first') return new Response(path)
      return bad === null ? new Response(null, { status: 403 }) : new Response(bad)
    }
    await expect(ensureModel(small, true, () => {}, request)).rejects.toThrow('verify')
    const db = await openDB('rchat-whisper')
    expect(await db.count('files')).toBe(0)
    db.close()
  }
})

test('only complete revisions are ready and corrupt cached data is refused at load time', async () => {
  expect(await hasLocalModel(tiny.id)).toBe(false)
  const db = await openDB('rchat-whisper')
  const model = localModel(tiny.id)
  for (const file of model.files) {
    expect(await hasLocalModel(tiny.id)).toBe(false)
    await db.put('files', new ArrayBuffer(1), [model.id, file.sha256])
  }
  db.close()
  expect(await hasLocalModel(tiny.id)).toBe(true)
  expect(await hasLocalModel(base.id)).toBe(false)
  await expect(modelReader(model)(`/models/${tiny.id}/config.json`)).rejects.toThrow('damaged')
})

test('a cache check, pre-cancelled work, an unknown model and empty PCM start no worker', async () => {
  globals.Worker = TestWorker
  expect(await hasLocalModel(tiny.id)).toBe(false)
  const options = { signal: new AbortController().signal, allowDownload: false }
  await expect(prepareLocalModel(tiny.id, { signal: AbortSignal.abort() })).rejects.toHaveProperty(
    'name',
    'AbortError'
  )
  await expect(prepareLocalModel('other', options)).rejects.toThrow('Whisper')
  expect(await localTranscribe(new Float32Array(), tiny.id, options)).toBe('')
  expect(workers).toHaveLength(0)
})

test('a silent worker cannot keep Whisper starting forever, and download time is independent', async () => {
  globals.Worker = TestWorker
  const clock = testClock()
  const signal = new AbortController().signal
  const stalled = prepareLocalModel(tiny.id, { signal })
  const retry = prepareLocalModel(tiny.id, { signal })
  clock.advance(60_000)
  await expect(stalled).rejects.toThrow('worker')
  expect(workers[0].terminated).toBe(true)
  workers[1].onmessage?.({ data: { progress: 0 } })
  clock.advance(120_000)
  expect(workers[1].terminated).toBe(false)
  workers[1].onmessage?.({ data: { text: '' } })
  await retry
})

test('a call reuses its prepared worker, transfers only the requested slice and cancels queued work independently', async () => {
  globals.Worker = TestWorker
  const signal = new AbortController().signal
  const progress: number[] = []
  const ready = prepareLocalModel(tiny.id, { signal, onProgress: n => progress.push(n) })
  const worker = workers[0]
  expect(worker.jobs[0].allowDownload).toBe(true)
  expect(worker.jobs[0].samples).toBeUndefined()
  worker.onmessage?.({ data: { progress: 0.5 } })
  worker.onmessage?.({ data: { text: '' } })
  await ready
  expect(progress).toEqual([0.5, 1])

  const audio = new Float32Array([0, 0.25, -0.5, 0])
  const options = { signal, language: 'es', allowDownload: false }
  const current = localTranscribe(audio.subarray(1, 3), tiny.id, options)
  const queued = new AbortController()
  const waiting = localTranscribe(audio, tiny.id, { ...options, signal: queued.signal })
  queued.abort()
  await expect(waiting).rejects.toHaveProperty('name', 'AbortError')
  expect(workers).toHaveLength(1)
  expect(worker.jobs).toHaveLength(2)
  expect(worker.jobs[1]).toEqual({
    model: tiny.id,
    samples: new Float32Array([0.25, -0.5]),
    allowDownload: false,
    language: 'es',
  })
  expect(worker.jobs[1].samples?.buffer.byteLength).toBe(8)
  expect(audio.buffer.byteLength).toBe(16)
  expect(worker.terminated).toBe(false)
  worker.onmessage?.({ data: { text: 'Hola' } })
  expect(await current).toBe('Hola')
  await removeLocalModel(tiny.id)
  expect(worker.terminated).toBe(true)
})

test('aborting active inference terminates WASM, rejects stale replies and lets the next job run', async () => {
  globals.Worker = TestWorker
  const request = new AbortController()
  const current = localTranscribe(new Float32Array(1), tiny.id, {
    signal: request.signal,
    allowDownload: false,
  })
  const next = prepareLocalModel(base.id, { signal: new AbortController().signal })
  request.abort()
  await expect(current).rejects.toHaveProperty('name', 'AbortError')
  expect(workers[0].terminated).toBe(true)
  workers[0].onmessage?.({ data: { text: 'obsolete' } })
  expect(workers[1].jobs[0].model).toBe(base.id)
  workers[1].onerror?.()
  await expect(next).rejects.toThrow('worker')
  expect(workers[1].terminated).toBe(true)
})

test('removing a model interrupts its download and cancels queued work for it', async () => {
  globals.Worker = TestWorker
  const signal = new AbortController().signal
  const downloads = Promise.allSettled([
    prepareLocalModel(tiny.id, { signal }),
    prepareLocalModel(tiny.id, { signal }),
  ])
  await removeLocalModel(tiny.id)
  expect((await downloads).map(result => result.status)).toEqual(['rejected', 'rejected'])
  expect(workers).toHaveLength(1)
  expect(workers[0].terminated).toBe(true)
})

test('ending the shared session stops the active worker without starting another queued job', async () => {
  globals.Worker = TestWorker
  const session = new AbortController()
  const pending = Promise.allSettled(
    LOCAL_MODELS.map(m => prepareLocalModel(m.id, { signal: session.signal }))
  )
  session.abort()
  expect((await pending).every(result => result.status === 'rejected')).toBe(true)
  expect(workers).toHaveLength(1)
  expect(workers[0].terminated).toBe(true)
})
