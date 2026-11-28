import { afterEach, describe, expect, test } from 'bun:test'
import { ApiClient, UNREADABLE } from '../api'
import { ops } from '../api/gen'
import { refusalOf } from '../api_errors'

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

const serve = (answer: Response) => {
  const sent: { url: string; init: RequestInit }[] = []
  globalThis.fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    sent.push({ url: String(input), init })
    return answer.clone()
  }) as typeof fetch
  return sent
}

const json = (body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json', ...headers },
  })

const client = () => new ApiClient('https://chat.example/api')

const user = { username: 'bob', display_name: 'Bob', avatar_kind: 'identicon', avatar_color: null }
const message = {
  id: 7,
  channel_id: 1,
  dm_id: null,
  thread_root_id: null,
  author: user,
  content: 'hi',
  created_at: 10,
  reply_count: 0,
  media: null,
  embeds: [],
  kind: 'user',
  call: null,
  reply_to: null,
}

describe('typed calls', () => {
  test('a call fills the path and the query and reads the answer against its schema', async () => {
    const sent = serve(json([message]))
    const list = await client().call(ops.channel_messages, {
      path: { id: 3 },
      query: { before: 9, limit: 2 },
    })
    expect(sent[0].url).toBe('https://chat.example/api/channels/3/messages?before=9&limit=2')
    expect(sent[0].init.method).toBe('GET')
    expect(list[0].author.avatar_image).toBeNull()
  })

  test('an answer that does not fit is refused as unavailable', async () => {
    serve(json([{ ...message, id: 'seven' }]))
    const r = await client()
      .call(ops.channel_messages, { path: { id: 3 } })
      .then(
        () => null,
        (e: unknown) => refusalOf(e)
      )
    expect(r).toMatchObject({ kind: 'unavailable', control: 'answer', message: UNREADABLE })
  })

  test('a paged operation gives its items and the cursor of the next page', async () => {
    const one = { id: 1, at: 2, actor: null, action: 'x', target: null, detail: {} }
    serve(json([one], { 'X-Next-Cursor': 'c2' }))
    const page = await client().call(ops.admin_audit, {})
    expect(page.next).toBe('c2')
    expect(page.items.map(e => e.id)).toEqual([1])
  })
})
