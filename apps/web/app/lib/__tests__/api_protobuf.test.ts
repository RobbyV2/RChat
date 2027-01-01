import { afterEach, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { ApiClient, ApiError, UNREADABLE } from '../api'
import { ops } from '../api/gen'
import { readJson, writeJson } from '../api/masks'
import type { Op } from '../api/ops'
import {
  ACCEPT,
  decode,
  encode,
  encodeBody,
  MAX_BYTES,
  MEDIA_TYPE,
  readProtobuf,
} from '../api/protobuf'
import { Secret } from '../secret'

const vectors: [string, string][] = JSON.parse(
  readFileSync(new URL('../../../../../crates/fed/tests/vectors/api.json', import.meta.url), 'utf8')
)

test('Rust and browser documents have identical bytes, nulls, UTF-8 and integer limits', () => {
  const inputs = [
    { scope: 'c2', last_read: 7 },
    { name: 'A\ufeff', perms: 18446744073709551615n, mask: 0n, icon: null },
    [
      { text: 'hello', x: -9223372036854775808n },
      { text: '\ufeffhi', x: 1.25, ok: false, nested: [null, {}, []] },
    ],
  ]
  const largeMask = { perms: 18446744073709551615n }
  expect(writeJson(largeMask)).toBe('{"perms":18446744073709551615}')
  expect(readJson(writeJson(largeMask))).toEqual(largeMask)
  expect(vectors).toHaveLength(inputs.length)
  for (const [i, [, hex]] of vectors.entries()) {
    const expected = Buffer.from(hex, 'hex')
    expect(Buffer.from(encode(inputs[i]))).toEqual(expected)
    expect(decode(expected, true)).toEqual(inputs[i])
  }
  expect(decode(encode({ array: [undefined, null], absent: undefined }))).toEqual({
    array: [null, null],
  })
  expect(() => encode({ password: Secret.of('private') })).toThrow()
  expect(() => encode(1n << 64n)).toThrow()
  expect(() => encode('\ud800')).toThrow()
  const special = decode(encode({ ['__proto__']: { safe: false }, constructor: 'x' })) as object
  expect(Object.hasOwn(special, '__proto__')).toBe(true)
  expect(Object.getPrototypeOf(special)).toBe(Object.prototype)
})

test('reject duplicate fields and roots, invalid UTF-8, unbounded lengths, and excess depth', () => {
  for (const hex of [
    '',
    '1200',
    '12021000',
    '1202180012021801',
    '120418011800',
    '12021802',
    '0a01610a016112024800',
    '0a016112024802120408011800120408011801',
    '1202480112021800',
    '12024001120408011801',
    '12024801120408011800',
    '120640ffffffff0f',
    '12033a01ff',
    '120931000000000000f07f',
    '12024001'.repeat(49) + '12021001',
    '1200'.repeat(65537),
  ])
    expect(() => decode(Buffer.from(hex, 'hex'))).toThrow()
  expect(encodeBody('x'.repeat(MAX_BYTES + 1))).toBeNull()
  expect(encodeBody(Array(65536).fill(0))).toBeNull()
})

test('a document decodes identically from one slice or many uneven chunks', async () => {
  const message = { text: 'café ✓', perms: 3n }
  const bytes = encode(message)
  const padded = new Uint8Array(bytes.length + 2).fill(255)
  padded.set(bytes, 1)
  for (const step of [bytes.length, 1, 7]) {
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new Uint8Array())
        for (let i = 1; i <= bytes.length; i += step)
          controller.enqueue(padded.subarray(i, Math.min(i + step, bytes.length + 1)))
        controller.close()
      },
    })
    expect(await readProtobuf(new Response(body))).toEqual(message)
    expect(body.locked).toBe(false)
  }
})

test('a short Content-Length cannot hide one byte beyond the document limit', async () => {
  let pulls = 0
  let cancelled = false
  const body = new ReadableStream<Uint8Array>(
    {
      pull(controller) {
        pulls++
        controller.enqueue(new Uint8Array(pulls === 1 ? MAX_BYTES : 1))
        if (pulls === 3) controller.close()
      },
      cancel() {
        cancelled = true
      },
    },
    { highWaterMark: 0 }
  )
  const response = new Response(body, { headers: { 'Content-Length': '5' } })
  await expect(readProtobuf(response)).rejects.toThrow('API document too large')
  expect(pulls).toBe(2)
  expect(cancelled).toBe(true)
  expect(body.locked).toBe(false)
})

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

const serve = (...replies: Response[]) => {
  const requests: Request[] = []
  globalThis.fetch = (async (url: RequestInfo | URL, init?: RequestInit) => {
    requests.push(new Request(url, init))
    const response = replies.shift()
    if (!response) throw new Error('Unexpected retry')
    return response
  }) as typeof fetch
  return requests
}

const binary = (value: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(encode(value), { status, headers: { 'Content-Type': MEDIA_TYPE, ...headers } })
const mark = { scope: 'c2', last_read: 7 }
const client = () => new ApiClient('https://chat.example/api')

test('a typed write upgrades after a binary answer and keeps paging, credentials and masks', async () => {
  const api = client()
  api.setToken(Secret.of('mine'))
  const role = {
    id: 2,
    name: 'readers',
    color: '#fff',
    perms: 18446744073709551615n,
    position: 0,
    color_names: true,
    hoist: false,
    icon: null,
    mentionable: false,
    display_position: null,
  }
  const requests = serve(binary(mark), binary(role), binary([], 200, { 'X-Next-Cursor': 'next' }))
  expect(await api.call(ops.mark_read, { body: mark })).toEqual(mark)
  expect(requests[0].headers.get('Accept')).toBe(ACCEPT)
  expect(requests[0].headers.get('Content-Type')).toBe('application/json')
  expect(await requests[0].json()).toEqual(mark)
  const update = { perms: role.perms, mask: 3n, icon: null, name: undefined }
  const answer = await api.call(ops.update_role, {
    path: { name: 'mine', id: 2 },
    body: update,
    headers: { 'X-Audit-Reason': 'test' },
  })
  expect(answer.perms).toBe(role.perms)
  expect(requests[1].headers.get('Authorization')).toBe('Bearer mine')
  expect(requests[1].headers.get('X-Audit-Reason')).toBe('test')
  expect(requests[1].headers.get('Content-Type')).toBe(MEDIA_TYPE)
  expect(decode(new Uint8Array(await requests[1].arrayBuffer()), true)).toEqual({
    perms: role.perms,
    mask: 3n,
    icon: null,
  })
  const page = await api.call(ops.admin_audit, { query: { cursor: 'start' } })
  expect(page).toEqual({ items: [], next: 'next' })
  expect(requests[2].url).toContain('cursor=start')
})

test('legacy, retargeted, explicitly JSON and rejected writes never get replayed', async () => {
  const api = client()
  const requests = serve(
    Response.json(mark),
    binary(mark),
    Response.json(mark),
    new Response('no', { status: 415 }),
    binary(mark),
    Response.json(mark)
  )
  await api.call(ops.mark_read, { body: mark })
  await api.call(ops.mark_read, { body: mark })
  await api.call(ops.mark_read, { body: mark, headers: { accept: 'application/json' } })
  const failure = await api.call(ops.mark_read, { body: mark }).catch((e: unknown) => e)
  expect(failure).toMatchObject({ status: 415 })
  expect(requests).toHaveLength(4)
  await api.call(ops.mark_read, { body: mark })
  api.setBase('https://different.example/api')
  await api.call(ops.mark_read, { body: mark })
  expect(requests.map(r => r.headers.get('Content-Type'))).toEqual([
    'application/json',
    'application/json',
    'application/json',
    MEDIA_TYPE,
    'application/json',
    'application/json',
  ])
})

test('binary errors retain retry details and successful answers must fit OpenAPI', async () => {
  const api = client()
  serve(
    binary({ error: 'Slow down', reason: { kind: 'rate', retry_after: 9 } }, 429, {
      'Retry-After': '9',
    }),
    binary({ ok: 'no' }),
    new Response(Uint8Array.of(18, 0), { headers: { 'Content-Type': MEDIA_TYPE } })
  )
  const err = await api.call(ops.mark_read, { body: mark }).catch((e: unknown) => e)
  expect(err instanceof ApiError).toBe(true)
  expect(err).toMatchObject({ status: 429, retryAfter: 9, refusal: { reason: { kind: 'rate' } } })
  for (let i = 0; i < 2; i++) await expect(api.call(ops.health, {})).rejects.toThrow(UNREADABLE)
})

test('uploads, forms, incoming hooks and public raw requests keep their contracts', async () => {
  const api = client()
  const requests = serve(
    binary({ ok: true }),
    binary({
      id: 'f',
      kind: 'server',
      filename: 'a',
      removed: false,
      removed_by_author: false,
      spoiler: false,
    }),
    new Response('done'),
    new Response('done'),
    Response.json({ id: 1 }, { status: 202 }),
    Response.json(mark),
    binary({ ok: true }, 202)
  )
  await api.call(ops.health, {})
  const form = new FormData()
  form.set('file', 'abc')
  await api.call(ops.upload_media, { body: form })
  expect(requests[1].headers.get('Content-Type')).toMatch(/^multipart\/form-data;/)
  expect((await requests[1].formData()).get('file')).toBe('abc')
  await api.call(ops.open_device_media, { path: { id: 'i', pin: 'p' }, body: new Blob(['raw']) })
  expect(await requests[2].text()).toBe('raw')
  await api.call(ops.pow_pass, { body: new URLSearchParams({ a: 'b' }) })
  expect(await requests[3].text()).toBe('a=b')
  await api.call(ops.execute_hook, {
    path: { id: '1', token: 'public' },
    body: { content: 'test' },
  })
  expect(requests[4].headers.get('Content-Type')).toBe('application/json')
  const raw = await api.send('POST', '/read', mark)
  expect(await raw.json()).toEqual(mark)
  expect(requests[5].headers.get('Accept')).toBeNull()
  await api.call(ops.send_app_signal, { path: { app: 1 }, body: { name: 'a', values: {} } })
  expect(requests[6].headers.get('Content-Type')).toBe(MEDIA_TYPE)
  expect(requests[6].headers.get('Accept')).toBe(ACCEPT)
})

// Measure the actual transport choices at fetch for the entire generated
// table. A refusal avoids manufacturing a success object for every schema.
test('every generated JSON operation negotiates, except the public webhook endpoints', async () => {
  type Shape = { requestBody?: { content?: Record<string, unknown> } }
  const { paths } = JSON.parse(
    readFileSync(new URL('../../../../../assets/openapi.json', import.meta.url), 'utf8')
  ) as { paths: Record<string, Record<string, Shape>> }
  const hooks = new Set([
    'execute',
    'execute_hook',
    'edit_hook_message',
    'webhook_info',
    'delete_hook_message',
  ])
  const api = client()
  const requests: RequestInit[] = []
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    requests.push(init)
    return requests.length === 1
      ? binary({ ok: true })
      : Response.json({ error: 'test' }, { status: 400 })
  }) as typeof fetch
  await api.call(ops.health, {})
  let writes = 0
  let answers = 0
  let either = 0
  for (const [id, op] of Object.entries(ops)) {
    const schema = paths['/api/v1' + op.path][op.method.toLowerCase()]
    const json = !!schema.requestBody?.content?.['application/json']
    const eligible = !hooks.has(id)
    const args = json ? { body: { op: id } } : {}
    const operation: Op<unknown, unknown, unknown, unknown, boolean> = op
    const failure = await api.call(operation, args).catch((e: unknown) => e)
    expect(failure).toMatchObject({ status: 400 })
    const request = requests.at(-1)!
    const headers = new Headers(request.headers)
    const asked = headers.get('Accept') === ACCEPT
    const sent = headers.get('Content-Type') === MEDIA_TYPE
    expect([id, asked, sent]).toEqual([id, eligible && !!op.ok, eligible && json])
    if (sent) {
      expect(decode(request.body as Uint8Array)).toEqual(args.body)
      writes++
    }
    if (asked) answers++
    if (asked || sent) either++
  }
  expect(requests.length).toBe(Object.keys(ops).length + 1)
  expect(writes).toBeGreaterThanOrEqual(342)
  expect(answers).toBeGreaterThanOrEqual(832)
  expect(either).toBeGreaterThanOrEqual(835)
})
