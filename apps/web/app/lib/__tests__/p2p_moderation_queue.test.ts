import { expect, test } from 'bun:test'
import type { ServerCtx } from '../p2p/server/context'
import { runMods } from '../p2p/server/moderation'
import { flush } from './helpers/test_clock'
import { Hub, ManualClock, joinWithCode, makeMember } from './p2p_server_net'

const waiting = async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const alice = await makeMember(hub, 'Alice', clock)
  const bob = await makeMember(hub, 'Bob', clock)
  const { servers } = alice
  const room = await servers.create('Mods')
  await joinWithCode(clock, alice, room, bob)
  await alice.node.setPaused(true)
  const cx = servers as unknown as ServerCtx
  const rt = cx.ensureRt(room)
  rt.reports.clear()
  const ran: string[] = []
  const queue = (act: string) =>
    servers.moderate(room, { act }, async () => {
      ran.push(act)
      return act
    })
  const first = queue('First')
  clock.t++
  const next = queue('Next')
  await flush()
  const [a, b] = rt.mods
  const check = (at: number, state = [room]) => {
    rt.reports.set(bob.node.ik, { at, state })
    return runMods(cx, room)
  }
  return { servers, store: alice.store, room, rt, first, next, ran, queue, a, b, check }
}

test('cancelling during sync leaves the next action waiting for its own fresh heads', async () => {
  const { servers, room, rt, first, next, ran, a, b, check } = await waiting()
  const checking = check(a.at)
  servers.moderation.cancelMod(room, a.id)
  await checking
  expect(await first).toBeNull()
  expect(ran).toEqual([])
  expect(rt.mods).toEqual([b])
  await check(b.at)
  expect(await next).toBe('Next')
  expect(ran).toEqual(['Next'])
})

test('cancelling the entire queue during sync signs nothing', async () => {
  const { servers, room, rt, first, next, ran, a, b, check } = await waiting()
  const checking = check(a.at)
  servers.moderation.cancelMod(room, a.id)
  servers.moderation.cancelMod(room, b.id)
  await checking
  expect(await Promise.all([first, next])).toEqual([null, null])
  expect(ran).toEqual([])
  expect(rt.modsBusy).toBe(false)
})

test('Apply anyway during a sync check runs the selected action even without fresh heads', async () => {
  const { servers, room, rt, first, next, ran, a, b, check } = await waiting()
  const checking = check(a.at - 1)
  servers.moderation.applyAnyway(room, b.id)
  await checking
  expect(ran).toEqual(['Next'])
  expect(await next).toBe('Next')
  expect(rt.mods).toEqual([a])
  servers.moderation.cancelMod(room, a.id)
  expect(await first).toBeNull()
})

test('Apply anyway takes priority when fresh heads also cover the queue', async () => {
  const { servers, room, first, next, ran, b, check } = await waiting()
  const checking = check(b.at)
  servers.moderation.applyAnyway(room, b.id)
  await checking
  expect(ran).toEqual(['Next', 'First'])
  expect(await Promise.all([first, next])).toEqual(['First', 'Next'])
})

test('stopping during sync cancels all waiting actions', async () => {
  const { servers, rt, first, next, ran, queue, b, check } = await waiting()
  const checking = check(b.at)
  servers.stop()
  await checking
  expect(rt.mods).toEqual([])
  expect(await Promise.all([first, next])).toEqual([null, null])
  expect(await queue('Late')).toBeNull()
  expect(ran).toEqual([])
})

test('a stopped sync check leaves the closed store alone when a head is missing', async () => {
  const { servers, store, first, next, ran, b, check } = await waiting()
  const checking = check(b.at, ['missing'])
  servers.stop()
  store.close()
  await checking
  expect(await Promise.all([first, next])).toEqual([null, null])
  expect(ran).toEqual([])
})

test('forgetting a room cancels its waiting actions', async () => {
  const { servers, room, rt, first, next, ran, queue } = await waiting()
  await servers.roles.leave(room)
  await servers.roles.forget(room)
  expect(rt.mods).toEqual([])
  expect(await Promise.all([first, next])).toEqual([null, null])
  expect(await queue('Late')).toBeNull()
  expect(ran).toEqual([])
})
