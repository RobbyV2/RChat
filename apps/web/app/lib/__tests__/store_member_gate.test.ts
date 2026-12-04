import { afterEach, beforeEach, expect, test } from 'bun:test'
import { resetSessionCaches, useStore } from '../store'
import type { WsEvent } from '../types'
import { accountBackground, me, serverAnswer, serverDetail, textChannel, until } from './fixtures'
import { writeJson } from '../api/masks'

const st = () => useStore.getState()
const dispatch = (ev: WsEvent) => st().applyWsEvent(ev)

const realFetch = globalThis.fetch
let requests: string[] = []

beforeEach(() => {
  resetSessionCaches()
  requests = []
  globalThis.fetch = (async (input: string | URL | Request) => {
    const url = new URL(String(input))
    requests.push(url.pathname)
    if (url.pathname.endsWith('/members')) return new Response(writeJson([]), { status: 200 })
    const detail = serverAnswer('s', { channels: [{ ...textChannel(99), name: 'lfg' }] })
    return new Response(writeJson(accountBackground(input) ?? detail), { status: 200 })
  }) as typeof fetch
  useStore.setState({
    guest: false,
    view: null,
    me: me('bob'),
    servers: { s: serverDetail('s') },
    members: {},
    hoisted: {},
  })
})

afterEach(() => {
  globalThis.fetch = realFetch
})

test('being let in reloads the server, so its channels and members show at once', async () => {
  dispatch({ type: 'member_gate', server: 's', username: 'bob', state: 'in', missing: [] })
  await until(() => st().servers.s.channels.some(c => c.name === 'lfg'))
  expect(st().servers.s.channels.map(c => c.name)).toContain('lfg')
  await until(() => requests.some(r => r.endsWith('/servers/s/members')))
  expect(requests).toContain('/api/servers/s/members')
})

test('a hold reloads the server without asking for its members', async () => {
  dispatch({ type: 'member_gate', server: 's', username: 'bob', state: 'held', missing: [] })
  await until(() => st().servers.s.channels.some(c => c.name === 'lfg'))
  expect(st().servers.s.channels.map(c => c.name)).toContain('lfg')
  expect(requests.some(r => r.endsWith('/members'))).toBe(false)
})

test("someone else's gate and an unknown server change nothing", async () => {
  dispatch({ type: 'member_gate', server: 's', username: 'carol', state: 'in', missing: [] })
  dispatch({ type: 'member_gate', server: 'gone', username: 'bob', state: 'in', missing: [] })
  await Promise.resolve()
  expect(requests).toEqual([])
  expect(st().servers.gone).toBeUndefined()
})
