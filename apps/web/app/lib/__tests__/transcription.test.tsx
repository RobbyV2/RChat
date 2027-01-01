import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { TranscriptAction, TranscriptionSettings } from '../../components/transcription'
import { TranscriptDialog } from '../../components/transcription/dialog'
import { EphemeralText } from '../../components/transcription/text'
import { AccountProvider } from '../client/react'
import { cachedMasks, resetMasking, setMasking } from '../profanity'
import {
  approvedTranscriber,
  decodeMessage,
  LOCAL_MODELS,
  readAudioBytes,
  transcriptionEndpoint,
  transcriptionOptions,
} from '../transcription'
import { wav } from '../transcription/audio'
import { memoryStorage } from './fixtures'
import { testAccount } from './test_account'

const globals = globalThis as unknown as Record<string, unknown>
const original = {
  fetch: globals.fetch,
  OfflineAudioContext: globals.OfflineAudioContext,
  Worker: globals.Worker,
}
afterEach(() => {
  Object.assign(globals, original)
  memoryStorage.clear()
  resetMasking()
})

test('transcripts and captions respect the personal filter without retaining text in the shared cache', async () => {
  const account = testAccount('alice')
  resetMasking()
  expect(await setMasking(true, async () => text => text.replace('bad', '***'))).toBe(true)
  const show = (profanityReady: boolean) => {
    Object.assign(account.store.getInitialState(), { profanityReady })
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <EphemeralText text="private bad <tag>" />
      </AccountProvider>
    )
  }
  const filtered = show(true)
  expect(filtered).toContain('***')
  expect(filtered).not.toContain('bad')
  expect(show(false)).toContain('private bad &lt;tag&gt;')
  expect(cachedMasks()).toBe(0)
})

const remote = {
  provider: 'remote',
  endpoint: 'https://speech.example.com:8443/v1/audio/transcriptions',
  endpointModel: 'custom/multilingual-v2',
} as const
const key = 'test-key-discard-after-use'
const pcm = new Float32Array([-2, -0.5, 0, 0.5, 2])
const fresh = () => new AbortController().signal
const stored = () =>
  Array.from({ length: memoryStorage.length }, (_, i) =>
    memoryStorage.getItem(memoryStorage.key(i)!)
  ).join(' ')

test('transcription defaults to local, passive and off for calls', () => {
  const account = testAccount('alice')
  const { prefs, key } = transcriptionOptions(account).state.get()
  expect(key).toBeNull()
  expect(prefs).toMatchObject({
    provider: 'local',
    automatic: false,
    endpoint: '',
    model: LOCAL_MODELS[0].id,
  })
  const settings = renderToStaticMarkup(
    <AccountProvider session={account}>
      <TranscriptionSettings />
    </AccountProvider>
  )
  for (const label of [
    'Whisper model',
    'Spoken language',
    'Download model',
    'Hugging Face',
    'Start live captions automatically',
  ])
    expect(settings).toContain(label)
  expect(settings).not.toContain('type="password"')
  const source = 'blob:preview'
  const trigger = renderToStaticMarkup(<TranscriptAction source={source} />)
  expect(trigger).toContain('Transcribe')
  expect(trigger).toContain('aria-haspopup="dialog"')
  expect(trigger).not.toContain('<dialog')
  expect(renderToStaticMarkup(<TranscriptAction source={source} open={false} />)).toBe('')
  const view = renderToStaticMarkup(
    <AccountProvider session={account}>
      <TranscriptAction source={source} open name="Message.wav" />
    </AccountProvider>
  )
  expect(view).toContain('aria-modal="true"')
  expect(view).toContain('Checking for a downloaded model')
  expect(view).toContain('role="status"')
  expect(view).not.toContain(source)
})

test('message and call consent name the service and risks without contacting it or exposing secrets', () => {
  const account = testAccount('alice')
  const options = transcriptionOptions(account)
  let calls = 0
  globals.fetch = async () => {
    calls++
    return new Response()
  }
  options.save(remote, key)
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <TranscriptionSettings />
      <TranscriptAction source="https://media.example.com/private" open />
      <TranscriptDialog onReady={() => {}} onClose={() => {}} />
    </AccountProvider>
  )
  expect(html.match(/<dialog /g)).toHaveLength(2)
  expect(html).toContain('Send this audio')
  expect(html).toContain('Send audio for this call')
  expect(html).toContain('encrypted')
  expect(html).toContain('keep recordings')
  expect(html).toContain('type="password"')
  expect(html).toContain('Forget key')
  expect(html).not.toContain('Start live captions automatically')
  expect(html).not.toContain('media.example.com')
  expect(html).not.toContain(key)
  for (const dialog of html.split('<dialog ').slice(1)) {
    expect(dialog).toContain(remote.endpoint)
    expect(dialog).toContain(remote.endpointModel)
  }
  expect(calls).toBe(0)
})

test('settings are local to the account, keys stay in memory and consent is revoked on change or logout', () => {
  const account = testAccount('alice')
  const options = transcriptionOptions(account)
  options.save({ automatic: true })
  expect(transcriptionOptions(testAccount('alice')).state.get().prefs.automatic).toBe(true)
  options.save({ model: LOCAL_MODELS[1].id })
  expect(options.state.get().prefs.automatic).toBe(false)
  options.save({ ...remote, automatic: true, language: 'fr' }, key)
  const before = options.state.get()
  expect(before.prefs.automatic).toBe(false)
  expect(before.key).not.toBeNull()
  expect(stored()).not.toContain(key)
  expect(stored()).not.toContain('"key"')
  const reload = transcriptionOptions(testAccount('alice')).state.get()
  expect(reload.prefs).toEqual(before.prefs)
  expect(reload.key).toBeNull()
  for (const other of [testAccount('bob'), testAccount('alice', 'https://other.test')]) {
    const state = transcriptionOptions(other).state.get()
    expect(state.key).toBeNull()
    expect(state.prefs.provider).toBe('local')
  }
  expect(options.save({ endpoint: 'https://name:secret@elsewhere.example' })).toBe(false)
  expect(options.state.get()).toBe(before)
  options.save({ endpoint: 'https://elsewhere.example/v1/audio/transcriptions' })
  expect(before.signal.aborted).toBe(true)
  expect(options.state.get().key).toBeNull()
  options.save(remote, key)
  const last = options.state.get()
  account.lifetime.endSession()
  expect(last.signal.aborted).toBe(true)
  expect(options.state.get().key).toBeNull()
  expect(options.save(remote, key)).toBe(false)
  expect(transcriptionOptions(account).state.get().key).toBeNull()
})

test('the endpoint must be a full HTTPS or loopback URL without credentials or a query', () => {
  for (const endpoint of [
    'https://audio.example/v1/audio/transcriptions',
    'http://localhost:8000/transcribe',
    'http://127.0.0.1:5000/v1/audio/transcriptions',
    'http://[::1]:9000/transcribe',
  ])
    expect(transcriptionEndpoint(endpoint)).toBe(endpoint)
  for (const endpoint of [
    '/audio',
    'file:///audio',
    'ftp://localhost/audio',
    'http://audio.example/audio',
    'http://localhost.example.org/v1',
    'http://[::2]/v1',
    'https://auth@service.example/t',
    'https://a:b@service.example/t',
    'https://service.example/t?key=here',
    'https://service.example/t#private',
    'https://localhost\\@example.test/t',
    'https:///example.test/v1',
  ])
    expect(transcriptionEndpoint(endpoint)).toBeNull()
})

test('compatible API requests contain one plain mono WAV and the selected fields only', async () => {
  const options = transcriptionOptions(testAccount('alice'))
  options.save({ ...remote, language: 'es' }, key)
  const calls: { url: string; init: RequestInit }[] = []
  globals.fetch = async (url: string, init: RequestInit) => {
    calls.push({ url, init })
    return Response.json({ text: '  hola  ', segments: [] })
  }
  const transcribe = approvedTranscriber(options.state.get(), fresh())
  expect(await transcribe(pcm, fresh())).toBe('hola')
  expect(calls).toHaveLength(1)
  const { url, init } = calls[0]
  expect(url).toBe(remote.endpoint)
  expect(init).toMatchObject({
    method: 'POST',
    credentials: 'omit',
    referrerPolicy: 'no-referrer',
    redirect: 'error',
    cache: 'no-store',
  })
  expect(init.headers).toEqual({ Accept: 'application/json', Authorization: 'Bearer ' + key })
  const form = init.body as FormData
  expect([...form.keys()].sort()).toEqual(['file', 'language', 'model'])
  expect(form.get('language')).toBe('es')
  expect(form.get('model')).toBe(remote.endpointModel)
  const file = form.get('file') as File
  expect(file.name).toBe('audio.wav')
  expect(file.type).toBe('audio/wav')
  const bytes = Buffer.from(await file.arrayBuffer())
  expect(bytes.toString('ascii', 0, 4)).toBe('RIFF')
  expect(bytes.readUInt32LE(4)).toBe(bytes.length - 8)
  expect(bytes.toString('ascii', 8, 16)).toBe('WAVEfmt ')
  expect(bytes.readUInt16LE(22)).toBe(1)
  expect(bytes.readUInt32LE(24)).toBe(16000)
  expect(bytes.readUInt16LE(34)).toBe(16)
  expect(bytes.readUInt32LE(40)).toBe(10)
  expect(Array.from(pcm, (_, i) => bytes.readInt16LE(44 + 2 * i))).toEqual([
    -32768, -16384, 0, 16384, 32767,
  ])
  expect(stored()).not.toContain('hola')
  expect(stored()).not.toContain(key)
})

test('stopping a call, muting an interval or changing settings cancels requests and discards late text', async () => {
  const options = transcriptionOptions(testAccount('alice'))
  options.save(remote)
  const pending: AbortSignal[] = []
  const response = Promise.withResolvers<Response>()
  globals.fetch = (_: string, init: RequestInit) => {
    pending.push(init.signal!)
    return response.promise
  }
  const call = new AbortController()
  const segment = new AbortController()
  const transcribe = approvedTranscriber(options.state.get(), call.signal)
  const first = transcribe(pcm, segment.signal)
  segment.abort()
  const second = transcribe(pcm, fresh())
  call.abort()
  const next = approvedTranscriber(options.state.get(), fresh())
  const third = next(pcm, fresh())
  options.save({ provider: 'local' })
  expect(pending.map(signal => signal.aborted)).toEqual([true, true, true])
  response.resolve(Response.json({ text: 'late' }))
  for (const result of await Promise.allSettled([
    first,
    second,
    third,
    transcribe(pcm, fresh()),
    next(pcm, fresh()),
  ])) {
    expect(result).toMatchObject({ status: 'rejected', reason: { name: 'AbortError' } })
  }
  expect(pending.length).toBe(3)
})

test('invalid or oversized replies and errors cannot reflect credentials into a message', async () => {
  const options = transcriptionOptions(testAccount('alice'))
  options.save(remote, key)
  const read = approvedTranscriber(options.state.get(), fresh())
  for (const reply of [
    new Response(key, { status: 401 }),
    new Response(key),
    Response.json({ text: { unexpected: key } }),
    Response.json({ text: 'short', extra: 'a'.repeat(256 * 1024) }),
    new Error(key),
  ]) {
    globals.fetch = async () => {
      if (reply instanceof Error) throw reply
      return reply
    }
    await expect(read(pcm, fresh())).rejects.toThrow(
      /HTTP 401|JSON transcription|reach the endpoint/
    )
  }
})

test('media reads omit credentials and bound incoming chunks even without an honest length', async () => {
  const source = 'https://media.example/path'
  const seen: RequestInit[] = []
  globals.fetch = async (_: string, init: RequestInit) => {
    seen.push(init)
    return new Response('abcd', { headers: { 'Content-Length': '1' } })
  }
  await expect(readAudioBytes('https://a:b@media.example/path', fresh())).rejects.toThrow()
  await expect(readAudioBytes('data:,bad', fresh())).rejects.toThrow()
  await expect(readAudioBytes(source, AbortSignal.abort())).rejects.toThrow()
  await expect(readAudioBytes(source, fresh(), 2)).rejects.toThrow()
  await expect(readAudioBytes(new Blob(['abc']), fresh(), 2)).rejects.toThrow()
  expect(seen).toHaveLength(1)
  expect(seen[0]).toMatchObject({
    credentials: 'omit',
    redirect: 'error',
    referrerPolicy: 'no-referrer',
    cache: 'no-store',
  })
  expect(seen[0].headers).toBeUndefined()
  const bytes = await readAudioBytes(source, fresh(), 4)
  expect(new TextDecoder().decode(bytes)).toBe('abcd')
})

test('a mono recording reuses the decoded samples after validation', async () => {
  const samples = new Float32Array([0.25, -0.75])
  globals.OfflineAudioContext = class {
    async decodeAudioData() {
      return {
        length: samples.length,
        sampleRate: 16000,
        numberOfChannels: 1,
        getChannelData: () => samples,
      }
    }
  }
  expect(await decodeMessage(wav(pcm), fresh())).toBe(samples)
})

test('message decoding checks the container, downmixes channels and refuses obsolete work', async () => {
  const controller = new AbortController()
  let attempts = 0
  globals.OfflineAudioContext = class {
    constructor(channels: number, length: number, rate: number) {
      expect([channels, length, rate]).toEqual([1, 1, 16000])
    }
    async decodeAudioData() {
      if (++attempts === 2) controller.abort()
      return {
        length: 2,
        sampleRate: 16000,
        numberOfChannels: 2,
        getChannelData: (c: number) => new Float32Array(c === 0 ? [1, 0.25] : [-1, 0.75]),
      }
    }
  }
  await expect(
    decodeMessage(new Blob(['not audio'], { type: 'audio/wav' }), fresh())
  ).rejects.toThrow()
  const blob = wav(pcm)
  expect(await decodeMessage(blob, fresh())).toEqual(new Float32Array([0, 0.5]))
  await expect(decodeMessage(blob, controller.signal)).rejects.toHaveProperty('name', 'AbortError')
  expect(attempts).toBe(2)
})

test('local recognition of a missing model cannot download it or contact a fallback service', async () => {
  const options = transcriptionOptions(testAccount('alice'))
  options.save({ language: 'fr' })
  let calls = 0
  let job: unknown
  globals.fetch = async () => {
    calls++
    return new Response()
  }
  globals.Worker = class {
    onmessage?: (event: { data: { error: string } }) => void
    postMessage(message: unknown) {
      job = message
      this.onmessage?.({ data: { error: 'Missing model' } })
    }
    terminate() {}
  }
  const transcribe = approvedTranscriber(options.state.get(), fresh())
  await expect(transcribe(pcm, fresh())).rejects.toThrow('Missing model')
  expect(job).toMatchObject({ allowDownload: false, language: 'fr', samples: pcm })
  expect(calls).toBe(0)
})
