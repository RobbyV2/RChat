import { expect, test } from 'bun:test'
import type { MemberSum } from '../p2p/acl/summary'
import type { ServerCtx } from '../p2p/server/context'
import { syncPart, xferPart } from '../p2p/server/rt'
import { Hub, ManualClock, makeMember } from './p2p_server_net'

const member = (m: MemberSum['m'], facts: Partial<MemberSum> = {}): MemberSum => ({
  m,
  roles: [],
  devs: [],
  perms: 0,
  rank: [0, ''],
  profile: null,
  ...facts,
})

test('a new transfer list immediately replaces cached candidates, even with no membership change', async () => {
  const clock = new ManualClock()
  const { servers } = await makeMember(new Hub(), 'Alice', clock)
  const room = await servers.create('New')
  const host = servers as unknown as ServerCtx & { linkCandidates(room: string): string[] }
  host.rooms.set(room, { ...host.rooms.get(room)!, prev: 'before' })
  const before = host.ensureRt('before')
  const here = host.ensureRt(room)
  syncPart(before).sum = {
    ...before.sum,
    members: { bob: member('join'), cat: member('join'), old: member('ban') },
  }
  xferPart(here).carriedMembers = new Set(['cat', 'old'])
  expect(host.linkCandidates(room)).toEqual(['cat'])
  expect(servers.may(room, 'cat')).toBe('state')
  xferPart(here).carriedMembers = new Set(['bob', 'old'])
  expect(host.linkCandidates(room)).toEqual(['bob'])
  expect(servers.may(room, 'cat')).toBe(false)
  expect(servers.may(room, 'bob')).toBe('state')
  clock.t += servers.local.server.settleMs
  expect(host.linkCandidates(room)).toEqual([])
})

test('a room link during an interrupted join uses the current membership of the old copy', async () => {
  const clock = new ManualClock()
  const { servers } = await makeMember(new Hub(), 'Alice', clock)
  const room = await servers.create('New')
  const host = servers as unknown as ServerCtx
  host.rooms.set(room, {
    ...host.rooms.get(room)!,
    prev: 'before',
    joining: { via: 'resync', at: clock.now() },
  })
  const before = host.ensureRt('before')
  const here = host.ensureRt(room)
  syncPart(here).sum = { ...here.sum, members: {} }
  syncPart(before).sum = { ...before.sum, members: { bob: member('join'), cat: member('invite') } }
  expect(host.joinedOthers(room)).toEqual(['bob'])
  syncPart(before).sum = { ...before.sum, members: { bob: member('ban'), cat: member('join') } }
  expect(servers.may(room, 'bob')).toBe(false)
  expect(host.joinedOthers(room)).toEqual(['cat'])
  host.rooms.set(room, { ...host.rooms.get(room)!, joining: null })
  expect(host.joinedOthers(room)).toEqual([])
})
