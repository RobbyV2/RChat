import { describe, expect, test } from 'bun:test'
import { CANT_TEXT } from '../p2p/flows'
import { PROFILE_LOCKED_TEXT, PROFILE_OFTEN_TEXT, refreshMe } from '../p2p/server/storage'
import type { ServerCtx } from '../p2p/server/context'
import { memberOf } from '../p2p/state'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump, type Member } from './p2p_server_net'

type Inner = {
  emit: (room: string, t: string, make: () => Record<string, unknown>) => Promise<unknown>
  refreshMe: (room: string) => Promise<void>
  sumOf: (room: string) => Parameters<typeof memberOf>[0]
}
const inner = (m: Member) => m.servers as unknown as Inner
const stored = (m: Member, room: string, ik: string) =>
  memberOf(inner(m).sumOf(room), ik)?.profile ?? null

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

const pair = async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Club')
  await joinWithCode(clock, a, room, b)
  return { clock, a, b, room }
}

describe('a room profile over the global one', () => {
  test('the nickname shows after our own name and a contact name, before the global name', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, {
      nick: 'Robert',
      bio: 'here',
      av: { kind: 'color', bg: '#aa0000' },
    })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    expect(b.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.nameOf(b.node.ik)).toBe('Bob')
    expect(a.servers.profileName(b.node.ik, room)).toBe('Bob')
    expect(a.servers.roomProfileOf(room, b.node.ik)).toEqual({
      look: { name: 'Robert', avatar_kind: 'color', avatar_color: '#aa0000', avatar_image: null },
      bio: 'here',
      banner: null,
    })
    const row = a.servers.views.view(room)?.members.find(m => m.ik === b.node.ik)
    expect([row?.name, row?.nick, row?.av]).toEqual([
      'Robert',
      'Robert',
      { kind: 'color', bg: '#aa0000' },
    ])
  }, 60_000)

  test('our name for a contact stays ahead of their nickname', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    await a.node.addContact(await b.node.myCard())
    await pump(clock, () => b.node.contact(a.node.ik)?.state === 'incoming', 'request')
    await b.node.accept(a.node.ik)
    await pump(clock, () => a.node.contact(b.node.ik)?.state === 'mutual', 'mutual')
    const room = await a.servers.create('Club')
    await joinWithCode(clock, a, room, b)
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    const nick = () => a.servers.views.view(room)?.members.find(m => m.ik === b.node.ik)?.nick
    await pump(clock, () => nick() === 'Robert', 'nickname')
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    await a.node.rename(b.node.ik, 'Bobby')
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bobby')
  }, 60_000)

  test('the room mode takes the nickname, then every extra, out of what readers show', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert', bn: '#001122' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    expect(await refusal(b.servers.storage.setProfileMode(room, 'off'))).toBe(CANT_TEXT)
    await a.servers.storage.setProfileMode(room, 'no_names')
    await pump(clock, () => b.servers.roomProfileOf(room, b.node.ik).look === null, 'no names')
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.roomProfileOf(room, b.node.ik).banner).toBe('#001122')
    await a.servers.storage.setProfileMode(room, 'off')
    expect(a.servers.roomProfileOf(room, b.node.ik)).toEqual({
      look: null,
      bio: null,
      banner: null,
    })
    await a.servers.storage.setProfileMode(room, 'all')
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Robert')
  }, 60_000)

  test('a write that drops the extras is put right by the device that holds the intent', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    await inner(b).emit(room, 'profile', () => ({ name: 'Bob' }))
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Bob', 'dropped')
    expect(Object.entries(stored(b, room, b.node.ik) ?? {})).toEqual([['name', 'Bob']])
    await refreshMe(b.servers as unknown as ServerCtx, room)
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'restored')
    expect(stored(a, room, b.node.ik)).toMatchObject({ name: 'Bob', nick: 'Robert' })
    const before = stored(b, room, b.node.ik)
    await refreshMe(b.servers as unknown as ServerCtx, room)
    expect(stored(b, room, b.node.ik)).toBe(before)
  }, 60_000)

  test('an empty intent goes back to the global profile, and the eleventh write of an hour is refused', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    await b.servers.storage.setRoomProfile(room, {})
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Bob', 'cleared')
    expect(stored(a, room, b.node.ik)?.nick).toBeUndefined()
    expect((await b.store.room(room))?.profile).toBeUndefined()
    for (let i = 0; i < 8; i++) await b.servers.storage.setRoomProfile(room, { nick: `Rob${i}` })
    expect(await refusal(b.servers.storage.setRoomProfile(room, { nick: 'Late' }))).toBe(
      PROFILE_OFTEN_TEXT
    )
    expect((await b.store.room(room))?.profile).toEqual({ nick: 'Rob7' })
  }, 60_000)

  test('an upgrade carries what each member set for themselves into the new copy', async () => {
    const { clock, a, b, room } = await pair()
    await a.servers.storage.setRoomProfile(room, { nick: 'Ali' })
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert', bn: '#001122' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    const handed = refusal(a.servers.transfer.transfer(room, b.node.ik))
    await pump(clock, () => b.servers.transfer.transferAsks().length === 1, 'bob asked', 500)
    void b.servers.transfer.answerTransfer(b.servers.transfer.transferAsks()[0].key, true)
    expect(await handed).toBeNull()
    await pump(clock, () => !!a.servers.views.view(room)?.next, 'new copy', 1_000)
    const next = a.servers.views.view(room)!.next!
    await pump(clock, () => a.servers.myMembership(next) === 'join', 'alice in', 1_000, 90_000)
    await pump(
      clock,
      () => a.servers.nameOf(b.node.ik, next) === 'Robert',
      'his nickname in the new copy',
      1_000,
      90_000
    )
    await pump(clock, () => b.servers.nameOf(a.node.ik, next) === 'Ali', 'hers', 1_000, 90_000)
    expect(a.servers.roomProfileOf(next, b.node.ik).banner).toBe('#001122')
    expect((await b.store.room(next))?.profile).toEqual({ nick: 'Robert', bn: '#001122' })
  }, 120_000)

  test('a removal ends the room profile: back in, a member starts from the global one', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    await a.servers.roles.kick(room, b.node.ik)
    await pump(clock, () => b.servers.myMembership(room) === 'leave', 'kicked')
    await pump(clock, async () => !(await b.store.room(room))?.profile, 'intent gone')
    await joinWithCode(clock, a, room, b)
    await clock.advance(60_000)
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.views.view(room)?.members.find(m => m.ik === b.node.ik)?.nick).toBeUndefined()
    expect(stored(a, room, b.node.ik)?.nick).toBe('Robert')
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'set again')
  }, 60_000)

  test('a moderator resets and locks a room profile: it shows nothing, its member cannot set it, and an unlock gives it back', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert', bio: 'here', bn: '#001122' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    expect(await refusal(b.servers.storage.resetRoomProfile(room, a.node.ik, ['name'], null))).toBe(
      CANT_TEXT
    )
    expect(await refusal(b.servers.storage.unlockRoomProfile(room, a.node.ik))).toBe(CANT_TEXT)
    expect(await refusal(a.servers.storage.resetRoomProfile(room, a.node.ik, ['name'], null))).toBe(
      CANT_TEXT
    )
    expect(await refusal(a.servers.storage.resetRoomProfile(room, b.node.ik, [], null))).toBe(
      CANT_TEXT
    )

    await a.servers.storage.resetRoomProfile(room, b.node.ik, ['name', 'banner'], 86400)
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.roomProfileOf(room, b.node.ik)).toEqual({
      look: null,
      bio: 'here',
      banner: null,
    })
    const row = () => a.servers.views.view(room)?.members.find(m => m.ik === b.node.ik)
    expect([row()?.nick, row()?.profileLocked]).toEqual([undefined, true])
    expect(a.servers.roomLockOf(room, b.node.ik).locked).toBe(true)
    await pump(clock, () => b.servers.roomLockOf(room, b.node.ik).locked, 'bob sees the lock')
    await pump(
      clock,
      async () => JSON.stringify((await b.store.room(room))?.profile) === '{"bio":"here"}',
      'the reset parts leave what bob set'
    )
    await pump(
      clock,
      () => stored(a, room, b.node.ik)?.nick === undefined,
      'bob writes his profile without them'
    )
    expect(stored(a, room, b.node.ik)).toMatchObject({ name: 'Bob', bio: 'here' })
    expect(await refusal(b.servers.storage.setRoomProfile(room, { nick: 'Robert' }))).toBe(
      PROFILE_LOCKED_TEXT
    )
    const join = memberOf(inner(b).sumOf(room), b.node.ik)?.joinId
    await inner(b).emit(room, 'profile', () => ({
      name: 'Bob',
      nick: 'Sneaky',
      bio: 'here',
      in: join,
    }))
    await pump(clock, () => stored(a, room, b.node.ik)?.nick === 'Sneaky', 'a write past the lock')
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.roomProfileOf(room, b.node.ik).bio).toBe('here')

    await a.servers.storage.unlockRoomProfile(room, b.node.ik)
    expect(a.servers.roomLockOf(room, b.node.ik)).toEqual({ locked: false })
    expect(row()?.profileLocked).toBeUndefined()
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Sneaky')
    await pump(clock, () => !b.servers.roomLockOf(room, b.node.ik).locked, 'bob sees the unlock')
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'set again')
  }, 60_000)

  test('a lock ends on the reader clock, and a reset without one lets its member write again', async () => {
    const { clock, a, b, room } = await pair()
    await b.servers.storage.setRoomProfile(room, { nick: 'Robert' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Robert', 'nickname')
    await a.servers.storage.resetRoomProfile(room, b.node.ik, ['name'], null)
    expect(a.servers.nameOf(b.node.ik, room)).toBe('Bob')
    expect(a.servers.roomLockOf(room, b.node.ik)).toEqual({ locked: false })
    await pump(clock, async () => !(await b.store.room(room))?.profile, 'intent gone')
    await b.servers.storage.setRoomProfile(room, { nick: 'Bobby' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Bobby', 'a new nickname')
    await a.servers.storage.resetRoomProfile(room, b.node.ik, ['name'], 86400)
    await pump(clock, () => b.servers.roomLockOf(room, b.node.ik).locked, 'locked')
    expect(await refusal(b.servers.storage.setRoomProfile(room, { nick: 'Bobby' }))).toBe(
      PROFILE_LOCKED_TEXT
    )
    clock.t += 86_400_000
    expect(b.servers.roomLockOf(room, b.node.ik)).toEqual({ locked: false })
    await b.servers.storage.setRoomProfile(room, { nick: 'Bobby' })
    await pump(clock, () => a.servers.nameOf(b.node.ik, room) === 'Bobby', 'after the lock')
  }, 60_000)
  test('a server view carries the mode, our own profile and each member card part', async () => {
    const { clock, a, b, room } = await pair()
    expect(a.servers.views.view(room)).toMatchObject({
      profiles: 'all',
      profile: {},
      profileLock: { locked: false },
    })
    const mine = { nick: 'Robert', bio: 'here', av: { kind: 'identicon' as const }, bn: '#001122' }
    await b.servers.storage.setRoomProfile(room, mine)
    expect(b.servers.views.view(room)?.profile).toEqual(mine)
    expect(b.servers.myRoomProfile(room)).toEqual(mine)
    const row = (m: Member, ik: string) =>
      m.servers.views.view(room)?.members.find(x => x.ik === ik)
    await pump(clock, () => row(a, b.node.ik)?.nick === 'Robert', 'nickname')
    expect(row(a, b.node.ik)).toMatchObject({
      name: 'Robert',
      nick: 'Robert',
      av: { kind: 'identicon' },
      bio: 'here',
      bn: '#001122',
      resetProfile: true,
    })
    expect(row(a, a.node.ik)?.resetProfile).toBeUndefined()
    expect(row(b, a.node.ik)?.resetProfile).toBeUndefined()
    await a.servers.storage.setProfileMode(room, 'no_names')
    expect(a.servers.views.view(room)?.profiles).toBe('no_names')
    expect(row(a, b.node.ik)).toMatchObject({ name: 'Bob', bio: 'here' })
    expect(row(a, b.node.ik)?.nick).toBeUndefined()
    const at = Math.floor(clock.t / 1000)
    await a.servers.storage.resetRoomProfile(room, b.node.ik, ['bio'], 86400)
    expect(row(a, b.node.ik)?.bio).toBeUndefined()
    await pump(clock, () => b.servers.views.view(room)?.profileLock.locked === true, 'own lock')
    expect(b.servers.views.view(room)?.profileLock).toEqual({ locked: true, until: at + 86400 })
  }, 60_000)

  test('a lock that runs out builds the views again without any event', async () => {
    const { clock, a, b, room } = await pair()
    const until = Math.floor(clock.t / 1000) + 300
    await inner(a).emit(room, 'profile_reset', () => ({ to: b.node.ik, fields: [], until }))
    const locked = (m: Member) =>
      m.servers.views.view(room)?.members.find(x => x.ik === b.node.ik)?.profileLocked === true
    await pump(clock, () => locked(b), 'bob sees the lock')
    expect(locked(a)).toBe(true)
    let changes = 0
    const off = a.servers.onChange(id => {
      if (id === room && !locked(a)) changes += 1
    })
    await clock.advance(until * 1000 - clock.t + 2000)
    off()
    expect(changes).toBeGreaterThan(0)
    expect(locked(a)).toBe(false)
    expect(b.servers.views.view(room)?.profileLock).toEqual({ locked: false })
  }, 60_000)
})
