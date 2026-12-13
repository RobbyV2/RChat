import { afterEach, describe, expect, test } from 'bun:test'
import { formFor, hostedItem, openCount, p2pForms, reasonsOf, type ReportStatus } from '../reports'
import type { ReportRow } from '../api/gen'
import { loadPerms, wasmBuild } from './helpers/perms'
import {
  Hub,
  ManualClock,
  general,
  joinWithCode,
  makeMember,
  pump,
  restart,
  stopAll,
  stopMember,
} from './p2p_server_net'

const refusal = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('report forms and rows', () => {
  test('the room forms offer the reasons of the shared defaults', async () => {
    await loadPerms(wasmBuild)
    const forms = p2pForms()
    for (const about of ['message', 'member', 'server'] as const)
      expect(reasonsOf(formFor(forms, about)).map(r => r.id)).toContain('spam')
    expect(formFor({ forms: [] }, 'message')).toBeNull()
    expect(reasonsOf(null)).toEqual([])
  })

  test('a hosted row reads as an item, and open counts what waits', () => {
    const row = {
      id: 7,
      created_at: 10,
      reporter: { username: 'bob' },
      target: { username: 'eve' },
      target_kind: 'member',
      excerpt: 'x',
      reason: 'spam',
      reason_label: 'Spam',
      status: 'open',
    } as unknown as ReportRow
    expect(hostedItem(row)).toMatchObject({
      id: '7',
      at: 10_000,
      from: 'bob',
      about: 'member',
      target: 'eve',
      reason: 'Spam',
      status: 'open',
    })
    const s = (status: ReportStatus) => ({ status })
    expect(openCount([s('open'), s('in_review'), s('resolved'), s('dismissed')])).toBe(2)
  })
})

describe('reports in a room', () => {
  afterEach(() => stopAll())

  test('a member reports a message to the owner, who keeps it with the message and moves it on', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Club')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const ch = general(c, room)
    await c.servers.messages.send(room, { ch, body: 'buy cheap pills' })
    let id = ''
    await pump(
      clock,
      async () => {
        const m = (await b.servers.loadChannel(room, ch)).messages.find(
          x => x.body === 'buy cheap pills'
        )
        id = m?.id ?? ''
        return !!m
      },
      'Bob has the message'
    )
    await pump(
      clock,
      async () => (await a.servers.loadChannel(room, ch)).messages.some(x => x.id === id),
      'Alice has it too'
    )
    expect(await b.servers.reports.report(room, { kind: 'message', id, ch }, 'spam', 'again')).toBe(
      1
    )
    const kept = await a.servers.reports.reportsOf(room)
    expect(kept.map(r => [r.from, r.form, r.reason, r.note, r.status])).toEqual([
      [b.node.ik, 'message', 'spam', 'again', 'open'],
    ])
    expect(kept[0].ev?.ev.a).toBe(c.node.ik)
    expect(await b.servers.reports.reportsOf(room)).toEqual([])
    await a.servers.reports.setReportStatus(kept[0].id, 'resolved')
    expect((await a.servers.reports.reportsOf(room))[0].status).toBe('resolved')
    expect(
      await refusal(b.servers.reports.report(room, { kind: 'member', ik: b.node.ik }, 'spam', ''))
    ).toBe("You can't report yourself")
  }, 120_000)

  test('one member keeps only so many reports open in a moderator inbox', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Club')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const about = { kind: 'member' as const, ik: c.node.ik }
    for (let i = 0; i < 10; i++)
      expect(await b.servers.reports.report(room, about, 'spam', '')).toBe(1)
    expect(await b.servers.reports.report(room, about, 'spam', '')).toBe(0)
    const kept = await a.servers.reports.reportsOf(room)
    expect(kept.length).toBe(10)
    await a.servers.reports.setReportStatus(kept[0].id, 'dismissed')
    expect(await b.servers.reports.report(room, about, 'spam', '')).toBe(1)
  }, 120_000)

  test('a report nobody online takes waits, and goes to the owner once they are back', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Club')
    await joinWithCode(clock, a, room, b)
    stopMember(a)
    expect(
      await b.servers.reports.report(room, { kind: 'member', ik: a.node.ik }, 'other', '')
    ).toBe(0)
    expect(await b.servers.reports.queued(room)).toBe(1)
    const back = await restart(hub, a, clock)
    await pump(
      clock,
      async () => (await back.servers.reports.reportsOf(room)).length === 1,
      'Alice has the report'
    )
    await pump(clock, async () => (await b.servers.reports.queued(room)) === 0, 'Bob sent it')
  }, 120_000)
})
