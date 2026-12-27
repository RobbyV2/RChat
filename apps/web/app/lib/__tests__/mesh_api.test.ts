import { expect, test } from 'bun:test'
import { createApi } from '../api'
import { sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { meshApi } from '../mesh_api'
import { meshSpaces, pairNode, unpairNode, type MeshReview } from '../mesh_pair'
import { readDownlinks } from '../mesh_serial/downlink'
import { ChannelPermBit } from '../perm_bits'
import type { RChatState } from '../store_types'
import { dmWith, me, serverDetail, textChannel, user } from './fixtures'

// Stop at the API client's transport boundary. Nothing leaves the process.
const local = (answers: unknown[]) => {
  const api = createApi('/api')
  const calls: unknown[] = []
  const { signal } = new AbortController()
  api.send = async (method, path, body, options) => {
    expect(options?.signal).toBe(signal)
    calls.push([method, path, body])
    return Response.json(answers.shift())
  }
  return { session: { api }, signal, calls }
}

const device = { id: 7, device_id: 'test-id', node_num: 0x80000001, scopes: ['c12'] }
const site = {
  instance_id: 'chat',
  kem_public: 'key',
  rate_secs: 120,
  days_kept: 30,
  devices: [device],
}

test('a stale review, another instance, guests and an ended session stop before any I/O', async () => {
  const { session, signal, calls } = local([])
  const state = { me: me('ann'), guest: false, instance: { id: 'other' } }
  const account = {
    ...session,
    conn: { origin: 'https://chat.test' },
    mode: 'shown',
    store: { getState: () => state },
  } as unknown as AccountSession
  // Deliberately omit the node link. None of these cases may reach it.
  const pair = (current: boolean) =>
    pairNode(
      account,
      { site, signal, current: () => current } as MeshReview,
      { addRchatChannel: true, okToMqtt: false },
      ['c12']
    )
  await expect(pair(true)).rejects.toThrow('no longer current')
  state.instance.id = site.instance_id
  await expect(pair(false)).rejects.toThrow('no longer current')
  await expect(unpairNode(account, device, AbortSignal.abort())).rejects.toThrow()
  state.guest = true
  await expect(pair(true)).rejects.toThrow('account')
  await expect(unpairNode(account, device, signal)).rejects.toThrow('account')
  expect(calls).toEqual([])
})

test('account operations use the server paths, preserve counter zero and retain read-only scope flags', async () => {
  const req = {
    device_id: device.device_id,
    node_num: device.node_num,
    scopes: device.scopes,
    ciphertext: 'ciphertext',
  }
  const readOnly = {
    scope: 'c12',
    pairing: 'A'.repeat(22),
    send: false,
    roots: [{ day: 4, row: 13, wire: 'wrapped', floor: 0 }],
    members: { pairings: [], next: null },
  }
  const pair = { id: device.id, scopes: [readOnly] }
  const { session, signal, calls } = local([
    site,
    pair,
    { ok: true },
    { enabled: true },
    { enabled: false },
  ])
  expect(await sendTo(session, meshApi.devices(signal))).toEqual(site)
  expect(await sendTo(session, meshApi.pair(req, signal))).toEqual(pair)
  await sendTo(session, meshApi.unpair(7, signal))
  expect(await sendTo(session, meshApi.policy('club', signal))).toEqual({ enabled: true })
  expect(await sendTo(session, meshApi.setPolicy('club', false, signal))).toEqual({
    enabled: false,
  })
  expect(calls).toEqual([
    ['GET', '/mesh/devices', undefined],
    ['POST', '/mesh/devices', req],
    ['DELETE', '/mesh/devices/7', undefined],
    ['GET', '/servers/club/mesh', undefined],
    ['PUT', '/servers/club/mesh', { enabled: false }],
  ])
})

test('invalid limits, broadcast nodes and non-canonical or foreign scopes are refused', async () => {
  for (const patch of [
    { rate_secs: 0 },
    { days_kept: 91 },
    { devices: [{ ...device, node_num: 0xffffffff }] },
    { devices: [{ ...device, scopes: ['t1'] }] },
    { devices: [{ ...device, scopes: ['c01'] }] },
    { devices: [{ ...device, scopes: ['c12', 'c12'] }] },
    { devices: [device, { ...device, id: 8 }] },
    { devices: [device, { ...device, device_id: 'other' }] },
  ]) {
    const { session, signal } = local([{ ...site, ...patch }])
    await expect(sendTo(session, meshApi.devices(signal))).rejects.toThrow()
  }
})

test('ambiguous downlink choices and duplicate daily pairing keys cannot be used', async () => {
  const root = { day: 4, row: 13, wire: 'wrapped', floor: 0 }
  const scope = {
    scope: 'c12',
    pairing: 'A'.repeat(22),
    send: true,
    members: { pairings: [], next: null },
    roots: [root],
  }
  const { session, signal } = local([
    { device: null, scopes: ['c12'] },
    { device: 7, scopes: ['c12', 'c12'] },
    { id: 7, scopes: [scope, scope] },
    { id: 7, scopes: [{ ...scope, roots: [root, { ...root, row: 15 }] }] },
    { id: 7, scopes: [{ ...scope, roots: [] }] },
  ])
  for (let i = 0; i < 2; i++) await expect(sendTo(session, readDownlinks(signal))).rejects.toThrow()
  const { device_id, node_num, scopes } = device
  const pair = meshApi.pair({ device_id, node_num, scopes, ciphertext: 'ciphertext' }, signal)
  for (let i = 0; i < 3; i++) await expect(sendTo(session, pair)).rejects.toThrow()
})

test('only visible member channels and plain delivery DMs can be selected, even by a site admin', () => {
  const channel = { ...textChannel(1), my_perms: ChannelPermBit.ViewChannels }
  const state = {
    me: { ...me('ann'), is_site_admin: true, servers: [{ name: 'joined' }] },
    servers: {
      joined: serverDetail('joined', {
        channels: [
          channel,
          { ...textChannel(2), my_perms: 0n },
          { ...channel, id: 3, kind: 'forum' },
        ],
      }),
      other: serverDetail('other', { channels: [{ ...channel, id: 4 }] }),
    },
    dms: [
      dmWith(5, user('bob')),
      dmWith(6, user('cat')),
      dmWith(7, user('dan')),
      dmWith(8, user('eve')),
    ],
    blocked: { cat: true },
    settings: {},
    e2ee: {
      dms: { 7: 'encrypted' },
      peers: {},
      trust: {},
      prefs: {},
      modes: { def: false, dms: { 8: { encrypt: true, ever: true } } },
    },
  } as unknown as RChatState
  expect(meshSpaces(state).map(s => s.scope)).toEqual(['c1', 'd5'])
  expect(meshSpaces({ ...state, guest: true })).toEqual([])
  expect(meshSpaces({ ...state, me: null })).toEqual([])
  expect(meshSpaces({ ...state, channelLabelEpoch: 4 }).map(s => s.scope)).toEqual(['d5'])
})
