import { afterEach, describe, expect, test } from 'bun:test'
import { formFor, hostedItem, openCount, p2pForms, reasonsOf, type ReportStatus } from '../reports'
import type { ReportRow } from '../api/gen'
import { p2pAutomations } from '../automation_source'
import { consent, NO_RUNS } from '../automation_device'
import { ROLES } from '../p2p/acl/rules'
import { loadAutomation } from './helpers/automation'
import { b64u, fromB64u, randomBytes } from '../p2p/canonical'
import { badgeEvidence, onReport, retryReports } from '../p2p/server/reports'
import type { ServerCtx } from '../p2p/server/context'
import type { Session } from '../p2p/session'
import type { Message } from '../p2p/frames'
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
    expect(hostedItem({ ...row, reporter: null, automation: 'Word filter' })).toMatchObject({
      from: null,
      automation: 'Word filter',
    })
    const s = (status: ReportStatus) => ({ status })
    expect(openCount([s('open'), s('in_review'), s('resolved'), s('dismissed')])).toBe(2)
  })
})

describe('reports in a room', () => {
  afterEach(() => stopAll())

  test('a runner sends a report to the room owner with the verified doc name, once', async () => {
    await loadAutomation()
    const hub = new Hub()
    const clock = new ManualClock()
    const owner = await makeMember(hub, 'Alice', clock)
    let runs = NO_RUNS
    const runner = await makeMember(hub, 'Bob', clock, { servers: { automations: () => runs } })
    const member = await makeMember(hub, 'Carol', clock)
    const room = await owner.servers.create('Club')
    for (const m of [runner, member]) await joinWithCode(clock, owner, room, m)
    const role = await owner.servers.roles.createRole(room, {
      name: 'Runners',
      color: null,
      bits: ROLES,
    })
    await owner.servers.roles.assignRole(room, runner.node.ik, role)
    runs = consent(NO_RUNS, room, owner.node.ik)
    const saved = await p2pAutomations(owner.servers, room).create({
      name: 'Word filter',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'keywords', list: ['soda'] }],
      actions: [{ aid: 'flag', type: 'report', reason: 'spam', note: 'Check {server}' }],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved))
    await pump(
      clock,
      async () =>
        (await runner.servers.docs.roomDocs(room)).autos.length === 1 &&
        runner.servers.sumOf(room).members[runner.node.ik]?.roles.includes(role) === true,
      'runner has doc and permission',
      1000
    )
    const ch = general(member, room)
    await member.servers.messages.send(room, { ch, body: 'Buy soda today' })
    await pump(
      clock,
      async () => (await owner.servers.reports.reportsOf(room)).length === 1,
      'the owner took the report',
      1000
    )
    const rows = await owner.servers.reports.reportsOf(room)
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({
      auto: saved.ok.id,
      automation: 'Word filter',
      reason: 'spam',
      about: { kind: 'message', ch },
    })
    expect(rows[0].note.replace(/\u2060/g, '')).toBe('Check Club')
    expect(rows[0].ev?.ev.a).toBe(member.node.ik)
    await member.servers.messages.send(room, { ch, body: 'Buy more soda' })
    await pump(
      clock,
      async () => (await owner.servers.reports.reportsOf(room))[0]?.card?.count === 2,
      'both reports are gathered',
      1000
    )
    await clock.advance(30_000)
    const gathered = await owner.servers.reports.reportsOf(room)
    expect(gathered).toHaveLength(1)
    expect(gathered[0].card?.entries).toHaveLength(2)
    expect(gathered[0].note).toBe('2 entries\nBuy soda today\nBuy more soda')
    const replies: Message[] = []
    const session = {
      remote: { ik: member.node.ik },
      send: async (m: Message) => {
        replies.push(m)
      },
    } as unknown as Session
    await onReport(
      owner.servers as unknown as ServerCtx,
      {
        t: 'greport',
        room,
        id: b64u(randomBytes(16)),
        about: rows[0].about,
        reason: 'spam',
        auto: saved.ok.id,
        aid: 'flag',
        via: { auto: saved.ok.id },
      },
      session
    )
    expect(replies.at(-1)?.ok).toBe(false)
    expect(await owner.servers.reports.reportsOf(room)).toHaveLength(1)
  }, 120_000)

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
    const cx = b.servers as unknown as ServerCtx
    const summary = cx.sumOf(room)
    const about = { kind: 'message' as const, id, ch }
    expect(await badgeEvidence(cx, room, about)).toBeNull()
    // Only the routing hint is read by the device. The recipient and the
    // reporter's instance both authenticate the signed token on submission.
    const claims = {
      iss: 'https://remote.example',
      sub: 'carol@remote.example',
      aud: 'rchat-p2p-bind',
      exp: Math.ceil(clock.now() / 1000) + 300,
      ik: c.node.ik,
    }
    const binding = 'header.' + b64u(new TextEncoder().encode(JSON.stringify(claims))) + '.sig'
    const issuer = {
      me: cx.me,
      db: cx.db,
      clock,
      myMembership: () => 'join',
      sumOf: () => ({
        ...summary,
        members: { ...summary.members, [c.node.ik]: { ...summary.members[c.node.ik], binding } },
      }),
    } as unknown as ServerCtx
    const evidence = await badgeEvidence(issuer, room, about)
    expect(evidence?.target.username).toBe('carol@remote.example')
    expect(evidence?.target.p2p_events).toHaveLength(1)
    const wire = new TextDecoder().decode(fromB64u(evidence!.target.p2p_events[0]))
    expect(wire).toContain('buy cheap pills')
    expect(wire).toContain('dcert')
    expect(wire).not.toContain(b.node.ik)
    expect(await badgeEvidence(issuer, 'another-room', about)).toBeNull()
    expect(await badgeEvidence(issuer, room, { ...about, ch: 'elsewhere' })).toBeNull()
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

  test('parallel reports share the open limit and acknowledge only records they keep', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Alice', clock)
    const reporter = await makeMember(hub, 'Bob', clock)
    const room = await owner.servers.create('Club')
    await joinWithCode(clock, owner, room, reporter)
    const cx = owner.servers as unknown as ServerCtx
    const replies: Message[] = []
    const session = {
      remote: { ik: reporter.node.ik },
      send: async (m: Message) => {
        replies.push(m)
      },
    } as unknown as Session
    const report = (id: string) =>
      onReport(
        cx,
        {
          t: 'greport',
          room,
          id,
          reason: 'spam',
          about: { kind: 'server' },
        },
        session
      )
    const id = () => b64u(randomBytes(16))
    await Promise.all(Array.from({ length: 12 }, () => report(id())))
    const kept = await owner.servers.reports.reportsOf(room)
    expect(kept.length).toBe(10)
    expect(
      replies
        .filter(m => m.ok)
        .map(m => m.id)
        .sort()
    ).toEqual(kept.map(r => r.id).sort())
    await report(kept[0].id)
    expect(replies.at(-1)?.ok).toBe(true)
    expect((await owner.servers.reports.reportsOf(room)).length).toBe(10)
  }, 120_000)

  test('reports added while an earlier report is being delivered stay queued', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Alice', clock)
    const reporter = await makeMember(hub, 'Bob', clock)
    const room = await owner.servers.create('Club')
    await joinWithCode(clock, owner, room, reporter)
    const cx = reporter.servers as unknown as ServerCtx
    const peers = cx.joinedOthers
    cx.joinedOthers = () => []
    const { reports } = reporter.servers
    const send = (note: string) => reports.report(room, { kind: 'server' }, 'spam', note)
    await Promise.all([send('first'), send('second')])
    expect(await reports.queued(room)).toBe(2)
    const session = { remote: { ik: owner.node.ik } } as unknown as Session
    const request = cx.request
    let added = false
    try {
      cx.request = async (_s, msg) => {
        if (!added) {
          added = true
          await send('third')
        }
        return { t: 'greported', room, id: msg.id, ok: true }
      }
      await retryReports(cx, session)
      expect(added).toBe(true)
      expect(await reports.queued(room)).toBe(1)
    } finally {
      cx.request = request
      cx.joinedOthers = peers
    }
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
