import { afterEach, expect, test } from 'bun:test'
import { readJson } from '../api/masks'
import { compareId, groupBase } from '../group_socket/frames'
import { groupRecovery } from '../group_socket/history'
import { Secret } from '../secret'
import type { WsEvent } from '../types'
import { WsClient, type WsEndpoints } from '../ws'
import { media, msg, serverAnswer, textChannel } from './fixtures'
import { testClock, flush } from './helpers/test_clock'
import { testAccount } from './test_account'

class Socket {
  readyState = 0
  onopen?: () => void
  onclose?: (event: { code: number }) => void
  onmessage?: (event: { data: string }) => void
  sent: Record<string, unknown>[] = []

  constructor(public url: string) {}

  open() {
    this.readyState = 1
    this.onopen?.()
  }

  send(text: string) {
    this.sent.push(readJson(text) as Record<string, unknown>)
  }

  receive(event: unknown) {
    this.onmessage?.({ data: JSON.stringify(event) })
  }

  close(code = 1000) {
    this.readyState = 3
    this.onclose?.({ code })
  }
}

const mainURL = 'wss://chat.example:8443/prefix/api/v1/ws'
const origin = 'https://chat.example:8443'
const agreed = { type: 'hello', placement: { groups: [{ key: 'eu', servers: ['desk'] }] } }
const hello = { type: 'hello', group: 'eu', servers: ['desk'], from: '10-2' }
const at = (id: string, stream = 'g:eu') => ({ id, stream })
const message = (id: number, position: string) => ({
  type: 'message',
  server: 'desk',
  channel_id: 1,
  message: msg(id),
  at: at(position),
})
const clients: WsClient[] = []
afterEach(() => {
  for (const c of clients.splice(0)) c.stop()
})

function start(guest = false, url = mainURL, existing?: WsClient) {
  const clock = testClock()
  const mains: Socket[] = []
  const extra: Socket[] = []
  const events: WsEvent[] = []
  const gaps: string[][] = []
  const open = (to: string, into: Socket[]) => {
    const socket = new Socket(to)
    into.push(socket)
    return socket as unknown as WebSocket
  }
  const endpoints: WsEndpoints = {
    open: () => open(url, mains),
    groups: () => ({ origin, open: to => open(to, extra) }),
    reachable: async () => true,
    timings: () => ({ reconnect_floor_ms: 500, reconnect_base_ms: 500, reconnect_cap_ms: 500 }),
  }
  const client = existing ?? new WsClient(endpoints)
  existing?.retarget(endpoints)
  clients.push(client)
  client.onEvent = e => events.push(e)
  client.onGroupResync = names => gaps.push(names)
  client.start(guest ? null : Secret.of('member-token'))
  const main = mains[0]
  main.open()
  const ready = () => {
    main.receive(agreed)
    const g = extra[0]
    g.open()
    g.receive(hello)
    return g
  }
  return { client, mains, main, extra, events, gaps, clock, ready }
}

test('only the exact pinned versioned or unversioned WS origin is eligible', () => {
  expect(groupBase(mainURL, origin)).toBe(mainURL + '/g/')
  expect(groupBase('wss://chat.example:8443/api/ws', origin)).toBe(
    'wss://chat.example:8443/api/ws/g/'
  )
  for (const url of [
    'wss://chat.example/api/ws',
    'ws://chat.example:8443/api/ws',
    'wss://chat.example:8443@foreign.example/api/ws',
    mainURL + '?to=bad',
    mainURL + '#x',
    'wss://foreign.example/api/ws',
    mainURL + '/g/eu',
    'not a URL',
  ])
    expect(groupBase(url, origin)).toBeNull()
  expect(compareId('18446744073709551615-1', '18446744073709551614-9')).toBeGreaterThan(0)
  expect(compareId('10-12', '10-9')).toBeGreaterThan(0)
})

test('guests and malformed, duplicate or over-budget offers cannot create a receiver', () => {
  const guest = start(true)
  guest.main.receive(agreed)
  expect(guest.main.sent[0].caps).not.toContain('groups')
  expect(guest.extra).toHaveLength(0)
  const { main, extra } = start()
  main.receive({ type: 'placement_changed', group: 'eu', server: 'desk', realtime: 'own' })
  for (const groups of [
    [{ key: 'eu', servers: [] }],
    [{ key: '../foreign', servers: ['desk'] }],
    [{ key: 'default', servers: ['desk'] }],
    [
      { key: 'eu', servers: ['desk'] },
      { key: 'uk', servers: ['desk'] },
    ],
    [{ key: 'eu', servers: Array.from({ length: 1001 }, (_, i) => String(i)) }],
    Array.from({ length: 17 }, (_, i) => ({ key: 'g' + i, servers: ['s' + i] })),
  ])
    main.receive({ type: 'hello', placement: { groups } })
  expect(extra).toHaveLength(0)
  main.receive({ type: 'guest_name', name: 'ordinary' })
  main.receive(agreed)
  extra[0].url = 'wss://foreign.example/prefix/api/v1/ws/g/eu'
  extra[0].open()
  expect(extra[0].sent).toEqual([])
  expect(extra[0].readyState).toBe(3)
})

test('handover follows both authenticated offers, with the same tab and no voice or grants on the extra socket', () => {
  const { main, client, extra, events } = start()
  const auth = main.sent[0]
  expect(auth.tab).toMatch(/^[A-Za-z0-9_-]{22}$/)
  expect(auth.caps).toContain('groups')
  expect(auth.caps).toContain('e2ee1')
  main.receive(agreed)
  const g = extra[0]
  expect(g.url).toBe(mainURL + '/g/eu')
  g.receive(hello)
  expect(main.sent.some(m => m.type === 'group_ready')).toBe(false)
  g.open()
  expect(g.sent).toEqual([auth])
  expect(main.sent.some(m => m.type === 'group_ready')).toBe(false)
  g.receive({ ...hello, servers: ['desk', 'unoffered'] })
  expect(main.sent.at(-1)).toEqual({
    type: 'group_ready',
    group: 'eu',
    from: '10-2',
    servers: ['desk'],
  })
  client.setGrants({ other: Secret.of('grant') })
  client.subscribe(['other'])
  client.sendVoice({ type: 'p2p_who', hosters: ['alex'] })
  expect(main.sent.at(-1)?.type).toBe('p2p_who')
  expect(g.sent).toHaveLength(1)
  g.receive({ ...message(7, '11-0'), server: 'unoffered' })
  g.receive({ type: 'guest_name', name: 'never forwarded' })
  expect(events).toEqual([])
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '10-2' })
})

test('reconnect reuses the highest received group position, independent of main-stream deliveries', () => {
  const { main, mains, ready, client, extra } = start()
  const g = ready()
  g.receive(message(1, '11-11'))
  main.receive({ ...message(2, '80-1'), at: at('80-1', 'main') })
  client.reconnectAfterGap()
  g.receive({ type: 'ping', at: '12-0' })
  g.receive({ type: 'ping', at: '10-8' })
  mains[1].open()
  expect(mains[1].sent[0].tab).toBe(main.sent[0].tab)
  mains[1].receive(agreed)
  expect(extra).toHaveLength(1)
  expect(mains[1].sent.at(-1)).toEqual({
    type: 'group_ready',
    group: 'eu',
    servers: ['desk'],
    from: '12-0',
  })
  g.close(4409)
  expect(mains[1].sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '12-0' })
})

test('a join needs both sockets, a move catches up, and a stale close cannot replace the current lane', () => {
  const { client, main, extra, gaps, ready } = start()
  const g = ready()
  const notice = { type: 'placement_changed', server: 'news', group: 'eu', realtime: 'own' }
  g.receive({ ...notice, from: '12-0' })
  expect(main.sent.filter(m => m.type === 'group_ready')).toHaveLength(1)
  main.receive(notice)
  expect(main.sent.at(-1)).toEqual({
    type: 'group_ready',
    group: 'eu',
    servers: ['news'],
    from: '12-0',
  })
  main.receive({ ...notice, group: 'uk' })
  expect(gaps).toEqual([['news'], ['news']])
  expect(extra[1].url).toBe(mainURL + '/g/uk')
  client.leaveGroupServer('desk')
  expect(g.readyState).toBe(3)
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '12-0' })
  const count = main.sent.length
  g.close(4409)
  expect(main.sent).toHaveLength(count)
  main.receive({ type: 'placement_changed', group: 'uk', realtime: 'shared' })
  expect(extra[1].readyState).toBe(3)
})

test('queue overflow is scoped and 75 seconds of silence falls back once, then retries', () => {
  const { clock, main, extra, ready, gaps, events } = start()
  const g = ready()
  g.receive({ type: 'resync', servers: ['desk', 'not-ours'] })
  main.receive({ type: 'resync', servers: ['news'] })
  expect(gaps).toEqual([['desk'], ['news']])
  main.receive({ type: 'resync' })
  expect(events).toEqual([{ type: 'resync' }])
  clock.advance(74_999)
  expect(g.readyState).toBe(1)
  clock.advance(1)
  expect(g.readyState).toBe(3)
  expect(main.sent.filter(m => m.type === 'group_fallback')).toEqual([
    { type: 'group_fallback', group: 'eu', after: '10-2' },
  ])
  clock.advance(1000)
  expect(extra).toHaveLength(2)
})

test('drain requests fallback before replacing a socket, and stop clears every timer and late frame', () => {
  const { client, clock, main, extra, ready, events } = start()
  const g = ready()
  g.receive({ type: 'reconnect', after_ms: 1500 })
  clock.advance(1499)
  g.receive(message(3, '21-0'))
  clock.advance(1)
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '21-0' })
  expect(g.readyState).toBe(3)
  expect(extra).toHaveLength(2)
  client.stop()
  extra[1].open()
  expect(extra[1].sent).toEqual([])
  g.receive(message(4, '22-0'))
  expect(events).toHaveLength(1)
  expect(clock.pending).toBe(0)
})

test('no retry after 4404 or 4409, and three failed connects pause for five minutes', () => {
  for (const code of [4404, 4409]) {
    const { client, clock, ready, extra, main } = start()
    ready().close(code)
    clock.advance(300_001)
    expect(extra).toHaveLength(1)
    expect(main.sent.filter(frame => frame.type === 'group_fallback')).toHaveLength(
      code === 4409 ? 1 : 0
    )
    client.stop()
  }
  const { clock, main, extra, client } = start()
  const paused: string[] = []
  client.onGroupFallback = key => paused.push(key)
  main.receive(agreed)
  for (let i = 0; i < 3; i++) {
    extra[i].close(1006)
    if (i < 2) clock.advance(1000)
  }
  clock.advance(299_999)
  expect(paused).toEqual(['eu'])
  expect(extra).toHaveLength(3)
  clock.advance(1)
  expect(extra).toHaveLength(4)
})

test('overlapping delivery orders reactions, suppresses replay duplicates and retains deletion tombstones', () => {
  const { clock, main, ready, events } = start()
  const g = ready()
  const reaction = (n: number, id: string) => ({
    type: 'reaction_added',
    server: 'desk',
    channel_id: 1,
    username: 'bob',
    emoji: 'ok',
    count: n,
    message_id: 5,
    at: at(id),
  })
  g.receive(reaction(2, '12-9'))
  main.receive({ ...reaction(3, '15-0'), at: at('15-0', 'main') })
  expect(events).toEqual([])
  main.receive(message(5, '11-0'))
  g.receive(message(5, '11-0'))
  main.receive(reaction(1, '12-3'))
  g.receive(reaction(2, '12-9'))
  expect(events.map(e => (e.type === 'reaction_added' ? e.count : e.type))).toEqual([
    'message',
    2,
    3,
  ])
  g.receive({ type: 'message_deleted', id: 5, server: 'desk', channel_id: 1, at: at('16-0') })
  main.receive(message(5, '14-0'))
  main.receive(reaction(4, '17-0'))
  expect(events.map(e => e.type)).toEqual([
    'message',
    'reaction_added',
    'reaction_added',
    'message_deleted',
  ])
  clock.advance(120_001)
  main.receive(message(5, '11-0'))
  expect(events.at(-1)?.type).toBe('message')
})

test('a late edit cannot undo a newer one and an HTTP-recovered message is not delivered twice', () => {
  const { main, client, ready, events } = start()
  const g = ready()
  const edit = (content: string, id: string, stream: string) => ({
    type: 'message_updated',
    server: 'desk',
    channel_id: 1,
    message: msg(5, { content }),
    at: at(id, stream),
  })
  g.receive(edit('newest', '12-1', 'g:eu'))
  main.receive(edit('earlier', '11-9', 'main'))
  expect(events).toHaveLength(0)
  client.groupEvents.loadedPage([msg(5)])
  main.receive(message(5, '10-9'))
  main.receive(edit('late duplicate', '11-8', 'main'))
  expect(events.map(e => (e.type === 'message_updated' ? e.message?.content : e.type))).toEqual([
    'earlier',
    'newest',
  ])
})

test('ordinary history keeps group deletions, applies held edits and suppresses late replay', async () => {
  const account = testAccount('root', origin)
  const { main, ready, client, events } = start(false, mainURL, account.conn.ws)
  const { store } = account
  store.setState({
    view: { kind: 'channel', server: 'desk', channelId: 1 },
    servers: { desk: serverAnswer('desk', { channels: [textChannel(1)] }) },
  })
  client.onEvent = event => {
    events.push(event)
    store.getState().applyWsEvent(event)
  }
  const group = ready()
  const page = Promise.withResolvers<ReturnType<typeof msg>[]>()
  account.api.channelMessages = () => page.promise
  const opening = store.getState().jumpToPresent('c1')
  const channel = { server: 'desk', channel_id: 1 }
  group.receive({ type: 'message_deleted', ...channel, id: 2, at: at('11-0') })
  group.receive({
    type: 'media_removed',
    ...channel,
    message_id: 3,
    removed_by_author: true,
    at: at('11-1'),
  })
  group.receive({
    type: 'message_updated',
    ...channel,
    message: msg(4, { content: 'edited', edited_at: 100 }),
    at: at('11-2'),
  })
  page.resolve(Array.from({ length: 50 }, (_, i) => msg(i + 1, i === 2 ? { media: media() } : {})))
  await opening
  const rows = store.getState().messages.c1
  expect(rows).toHaveLength(49)
  expect(rows.some(m => m.id === 2)).toBe(false)
  expect(rows.find(m => m.id === 3)?.media?.removed).toBe(true)
  expect(rows.find(m => m.id === 4)?.content).toBe('edited')
  expect(store.getState().older.c1?.more).toBe(true)
  main.receive(message(4, '10-9'))
  expect(events.map(e => e.type)).toEqual(['message_deleted', 'media_removed', 'message_updated'])
})

test('losing membership closes the receiver and a late frame never reaches a new session', () => {
  const { client, main, ready, events, extra } = start()
  const group = ready()
  client.leaveGroupServer('desk')
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '10-2' })
  expect(group.readyState).toBe(3)
  client.start(Secret.of('replacement'))
  group.receive(message(1, '19-0'))
  main.receive(agreed)
  expect(events).toEqual([])
  expect(extra).toHaveLength(1)
})

test('an interrupted handover delivers each entry once across overlap, fallback and replay', () => {
  const { main, ready, events } = start()
  const group = ready()
  for (let id = 1; id <= 100; id++) {
    const frame = message(id, '11-' + id)
    if (id <= 25) main.receive(frame)
    if (id <= 66) group.receive(frame)
  }
  group.close(1006)
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '11-66' })
  for (let id = 50; id <= 100; id++) main.receive(message(id, '11-' + id))
  expect(events.map(event => (event.type === 'message' ? event.message.id : 0))).toEqual(
    Array.from({ length: 100 }, (_, n) => n + 1)
  )
})

test('a malformed position never advances the fallback cursor or leaks account events', () => {
  const { main, ready, events } = start()
  const group = ready()
  group.receive({ type: 'ping', at: '18446744073709551616-1' })
  group.receive({ type: 'sessions_changed', username: 'root' })
  expect(events).toEqual([])
  expect(main.sent.at(-1)).toEqual({ type: 'group_fallback', group: 'eu', after: '10-2' })
})

test('scoped recovery pages by id, keeps concurrent arrivals and ignores replaced views', async () => {
  const { store } = testAccount('root')
  const view = { kind: 'channel' as const, server: 'desk', channelId: 1 }
  store.setState({ view, messages: { c1: [msg(2), msg(3)] } })
  const pages: (number | undefined)[] = []
  let change = false
  const recover = groupRecovery({
    get: store.getState,
    set: store.setState,
    active: () => true,
    visible: () => true,
    pageSize: 2,
    fetchPage: async (_, page) => {
      pages.push(page.before)
      if (change) {
        store.setState({ view: null })
        return [msg(99)]
      }
      if (page.before === undefined) {
        store.setState({ messages: { c1: [msg(2), msg(3), msg(7)] } })
        return [msg(6), msg(5)]
      }
      return page.before === 5 ? [msg(4), msg(3)] : [msg(2)]
    },
    generation: () => 1,
    loading: () => false,
    newHistory: () => {},
    historyRows: rows => rows.filter(m => m.id !== 3),
    loadedPage: () => {},
    askP2p: () => {},
    unreads: async () => {},
    pins: () => {},
    retry: () => {
      throw new Error('unexpected retry')
    },
  })
  recover(['desk'])
  recover(['desk'])
  await flush()
  expect(pages).toEqual([undefined, 5, 3])
  const ids = () => store.getState().messages.c1?.map(row => row.id)
  expect(ids()).toEqual([2, 4, 5, 6, 7])
  change = true
  recover(['desk'])
  await flush()
  expect(ids()).toEqual([2, 4, 5, 6, 7])
})
