import { describe, expect, test } from 'bun:test'
import { sendWatched, watchable, type Carrier, type WatchedRequest } from '../api/watched'

type Heard = Carrier['onload']

// A carrier a test drives: it records what the transport did and answers when told.
class FakeCarrier implements Carrier {
  withCredentials = false
  responseType: XMLHttpRequestResponseType = ''
  status = 0
  statusText = ''
  response: unknown = null
  upload: Carrier['upload'] = { onprogress: null }
  onload: Heard = null
  onerror: Heard = null
  onabort: Heard = null
  opened: [string, string] | null = null
  headers: Record<string, string> = {}
  body: Document | XMLHttpRequestBodyInit | null | undefined
  answerHeaders = ''
  aborted = 0

  private tell(heard: Heard) {
    heard?.call(this as unknown as XMLHttpRequest, {} as ProgressEvent)
  }
  progress(loaded: number, total: number, lengthComputable = true) {
    const ev = { loaded, total, lengthComputable } as ProgressEvent
    this.upload.onprogress?.call(this as unknown as XMLHttpRequest, ev)
  }
  fail() {
    this.tell(this.onerror)
  }

  open(method: string, url: string) {
    this.opened = [method, url]
  }
  setRequestHeader(name: string, value: string) {
    this.headers[name] = value
  }
  getAllResponseHeaders() {
    return this.answerHeaders
  }
  send(body?: Document | XMLHttpRequestBodyInit | null) {
    this.body = body
  }
  abort() {
    this.aborted += 1
    this.tell(this.onabort)
  }
  answer(status: number, body: string | null, headers = '') {
    this.status = status
    this.response = body === null ? null : new Blob([body])
    this.answerHeaders = headers
    this.tell(this.onload)
  }
}

const request = (more: Partial<WatchedRequest> = {}): WatchedRequest => ({
  method: 'POST',
  headers: { Authorization: 'Bearer t' },
  body: 'the file',
  credentials: 'same-origin',
  ...more,
})

const failure = async (run: Promise<unknown>) => {
  try {
    await run
    return 'answered'
  } catch (e) {
    return e instanceof Error ? e.name : String(e)
  }
}

describe('a watched request', () => {
  test('says how its body leaves and answers like a fetch', async () => {
    const carrier = new FakeCarrier()
    const seen: [number, number][] = []
    const going = sendWatched(
      'https://a.example/api/v1/media',
      request(),
      (bytes, total) => seen.push([bytes, total]),
      () => carrier
    )
    expect(carrier.opened).toEqual(['POST', 'https://a.example/api/v1/media'])
    expect(carrier.headers).toEqual({ Authorization: 'Bearer t' })
    expect([carrier.body, carrier.responseType, carrier.withCredentials]).toEqual([
      'the file',
      'blob',
      false,
    ])
    carrier.progress(3, 8)
    carrier.progress(5, 0, false)
    carrier.progress(8, 8)
    carrier.answer(200, '{"id":"m1"}', 'Content-Type: application/json\r\nX-Next: c2\r\n')
    const response = await going
    expect(seen).toEqual([
      [3, 8],
      [8, 8],
    ])
    expect([response.status, response.ok, await response.json()]).toEqual([200, true, { id: 'm1' }])
    expect([response.headers.get('content-type'), response.headers.get('x-next')]).toEqual([
      'application/json',
      'c2',
    ])
  })

  test('a refusal is an answer, and an answer without a body has none', async () => {
    const refused = new FakeCarrier()
    const going = sendWatched(
      '/api/v1/media',
      request(),
      () => {},
      () => refused
    )
    refused.answer(413, '{"error":"File exceeds 25MB limit"}')
    const response = await going
    expect([response.status, response.ok]).toEqual([413, false])
    expect(await response.json()).toEqual({ error: 'File exceeds 25MB limit' })
    const empty = new FakeCarrier()
    const quiet = sendWatched(
      '/api/v1/media',
      request(),
      () => {},
      () => empty
    )
    empty.answer(204, '')
    expect([(await quiet).status, await (await quiet).text()]).toEqual([204, ''])
  })

  test('cookies of another origin go only when the request includes them', () => {
    const sent = (credentials: RequestCredentials) => {
      const carrier = new FakeCarrier()
      void sendWatched(
        '/x',
        request({ credentials }),
        () => {},
        () => carrier
      ).catch(() => {})
      return carrier.withCredentials
    }
    expect([sent('include'), sent('same-origin'), sent('omit')]).toEqual([true, false, false])
    const page = 'https://home.example/app/'
    expect(watchable('https://home.example/api/v1/media', 'same-origin', page)).toBe(true)
    expect(watchable('/api/v1/media', 'omit', page)).toBe(false)
    expect(watchable('https://other.example/api/v1/media', 'omit', page)).toBe(true)
  })

  test('stopping it aborts the carrier and fails as a stopped fetch does', async () => {
    const carrier = new FakeCarrier()
    const stop = new AbortController()
    const going = sendWatched(
      '/x',
      request({ signal: stop.signal }),
      () => {},
      () => carrier
    )
    stop.abort()
    expect([await failure(going), carrier.aborted]).toEqual(['AbortError', 1])
    const never = new FakeCarrier()
    const before = sendWatched(
      '/x',
      request({ signal: stop.signal }),
      () => {},
      () => never
    )
    expect([await failure(before), never.opened]).toEqual(['AbortError', null])
  })

  test('a request that cannot be sent fails as an unreachable fetch does', async () => {
    const carrier = new FakeCarrier()
    const going = sendWatched(
      '/x',
      request(),
      () => {},
      () => carrier
    )
    carrier.fail()
    expect(await failure(going)).toBe('TypeError')
    const odd = new FakeCarrier()
    const unread = sendWatched(
      '/x',
      request(),
      () => {},
      () => odd
    )
    odd.answer(0, null)
    expect(await failure(unread)).toBe('TypeError')
  })

  test('stopping after the answer does nothing more', async () => {
    const carrier = new FakeCarrier()
    const stop = new AbortController()
    const going = sendWatched(
      '/x',
      request({ signal: stop.signal }),
      () => {},
      () => carrier
    )
    carrier.answer(200, 'ok')
    expect((await going).status).toBe(200)
    stop.abort()
    expect(carrier.aborted).toBe(0)
  })
})
