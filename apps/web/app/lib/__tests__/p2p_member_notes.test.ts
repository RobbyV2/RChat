import { afterEach, describe, expect, test } from 'bun:test'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  restart,
  stopMember,
} from './p2p_server_net'
import { serverWire } from '../p2p/db'

describe('moderator notes and warnings', () => {
  afterEach(() => stopAll())

  test('notes require a restricted channel and Kick, deletion tombstones the signed note', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const notes = a.servers.memberNotes
    const to = c.node.ik
    expect(await notes.noteChannels(room, to)).toEqual([])
    await expect(notes.writeNote(room, to, general(a, room), { note: 'private' })).rejects.toThrow()
    const ch = await a.servers.addChannel(room, 'staff', { restrictView: true })
    expect(await notes.noteChannels(room, to)).toEqual([{ id: ch, name: 'staff' }])
    await expect(c.servers.memberNotes.noteChannels(room, a.node.ik)).rejects.toThrow()
    await expect(notes.writeNote(room, to, ch, { note: 'x'.repeat(1001) })).rejects.toThrow()
    const id = await notes.writeNote(room, to, ch, { note: 'Discussed the rules' })
    expect(await notes.listNotes(room, to, ch)).toMatchObject([{ id, note: 'Discussed the rules' }])
    await notes.writeNote(room, to, ch, { remove: id })
    expect(await notes.listNotes(room, to, ch)).toEqual([])
  }, 120_000)

  test('a queued reason reaches an offline member when both devices reconnect', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const to = c.node.ik
    stopMember(c)
    await a.servers.memberNotes.warn(room, to, 'Please stop flooding')
    const back = await restart(hub, c, clock)
    await pump(
      clock,
      () => back.servers.notices.noticesOf(room).some(n => n.text.includes('Please stop flooding')),
      'offline reason',
      1000,
      5000
    )
    await pump(
      clock,
      async () => ((await a.store.db.get('meta', 'member_warnings')) as unknown[]).length === 0,
      'receipt',
      1000,
      5000
    )
    expect(back.servers.notices.noticesOf(room)).toHaveLength(1)
  }, 120_000)

  test('only the target sees the reason and the signed marker counts once without a rule', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const b = await makeMember(hub, 'Bert', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    await joinWithCode(clock, a, room, b)
    await expect(c.servers.memberNotes.warn(room, a.node.ik, 'No')).rejects.toThrow()
    const id = await a.servers.memberNotes.warn(room, c.node.ik, 'Respect the rules')
    await pump(
      clock,
      () => c.servers.notices.noticesOf(room).some(n => n.text.includes('Respect the rules')),
      'Cora receives warning',
      1000,
      5000
    )
    await pump(
      clock,
      async () => !!(await b.store.db.get('events', id)),
      'Bert sees signed marker',
      1000,
      5000
    )
    const record = (await b.store.db.get('events', id))!
    expect(JSON.stringify(serverWire(record))).not.toContain('Respect the rules')
    expect(a.servers.notices.noticesOf(room)).toHaveLength(0)
    expect(b.servers.notices.noticesOf(room)).toHaveLength(0)
    expect(c.servers.notices.noticesOf(room)).toHaveLength(1)
    expect(await a.servers.leaderboard.memberCounters(room, c.node.ik)).toEqual([
      { name: 'warnings', value: 1 },
    ])
  }, 120_000)
})
