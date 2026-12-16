import { describe, expect, test } from 'bun:test'
import { AclWorld, devOwner, TestReplica } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { KICK, SERVER, type AclContent } from '../p2p/acl/rules'
import { CANT_TEXT, actParts, effectHolds } from '../p2p/flows'
import { emptySummary } from '../p2p/acl/summary'
import { EVERYONE, P, roomColor } from '../p2p/state'
import { CARD_KIND, NO_ABOUT, cardRef, p2pAbout, type ServerAbout } from '../server_about'
import { initialPreview, type Block, type PreviewLayout } from '../server_browser/preview'
import { Session } from '../p2p/session'
import { NO_CARD_CHANNEL } from '../p2p/server/card'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump, type Member } from './p2p_server_net'

const world = () => {
  const w = new AclWorld({ model: false, agreed: AGREED })
  w.genesis('O1', ['O'])
  w.channel('O1')
  return w
}
const role = (w: AclWorld, pos: number, bits: number) => w.ok('O1', 'role_create', { pos, bits }).id
const join = (w: AclWorld, dev: string) => {
  w.ok('O1', 'add', { to: devOwner(dev) })
  return w.ok(dev, 'join')
}
const about = (w: AclWorld) => p2pAbout(w.state().facts.about ?? null)

describe('about: a server keeps its description and icon in a register', () => {
  test('admitted by the generic rule; only owners and Manage server holders change it', () => {
    const w = world()
    const MGR = role(w, 5, SERVER)
    const MOD = role(w, 4, KICK)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MOD })
    expect(about(w)).toEqual(NO_ABOUT)
    const rows: [string, string, Record<string, unknown>, string, ServerAbout][] = [
      [
        'the owner',
        'O1',
        { text: 'Book talk', icon: 'identicon' },
        'A',
        { text: 'Book talk', icon: 'identicon' },
      ],
      [
        'Manage server',
        'A1',
        { text: 'Books and tea', icon: 'identicon' },
        'A',
        { text: 'Books and tea', icon: 'identicon' },
      ],
      [
        'a moderator without it',
        'B1',
        { text: 'Mine', icon: 'letter' },
        'A',
        { text: 'Books and tea', icon: 'identicon' },
      ],
      ['malformed fields, no strike', 'A1', { text: 7, icon: 'square', more: 1 }, 'A', NO_ABOUT],
    ]
    for (const [what, dev, c, verdict, want] of rows) {
      expect([what, w.act(dev, 'about', c).v.s]).toEqual([what, verdict])
      expect([what, about(w)]).toEqual([what, want])
    }
    expect(w.state().facts.about as unknown).toEqual({ text: 7, icon: 'square', more: 1 })
    w.ok('O1', 'add', { to: 'C' })
    expect(w.act('C1', 'about', { text: 'x' }).v.s).toBe('R')
  })

  test('the same writes read the same in every order; a demoted writer’s does not count', () => {
    const w = world()
    const MGR = role(w, 5, SERVER)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MGR })
    const P0 = w.heads()
    const a = w.ok('A1', 'about', { text: 'alpha' }, { ap: P0 })
    const b = w.ok('B1', 'about', { text: 'beta' }, { ap: P0 })
    const want = a.id < b.id ? 'alpha' : 'beta'
    expect(about(w).text).toBe(want)
    let s = 7
    for (let k = 0; k < 6; k++) {
      const order = [...w.all]
      for (let i = order.length - 1; i > 0; i--) {
        s = (s * 1103515245 + 12345) & 0x7fffffff
        const j = s % (i + 1)
        ;[order[i], order[j]] = [order[j], order[i]]
      }
      const r = new TestReplica(AGREED)
      for (const e of order) r.receive(e)
      expect(p2pAbout(r.state().facts.about ?? null).text).toBe(want)
    }
    w.ok('A1', 'about', { text: 'gamma' })
    expect(about(w).text).toBe('gamma')
    // B writes while the owner, concurrently, takes B's role: it stays live and doesn't count.
    const P1 = w.heads()
    w.ok('O1', 'revoke', { to: 'B', role: MGR })
    const late = w.ok('B1', 'about', { text: 'delta' }, { ap: P1 })
    expect(w.state().cut.has(late.id)).toBe(false)
    expect(about(w).text).toBe('gamma')
  })
})

describe('about between devices', () => {
  test('an owner’s change reaches members, keeps fields it does not know, and others may not write', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Readers')
    await joinWithCode(clock, a, room, b)
    await a.servers.emitter.setAbout(room, {
      text: '  Monthly books\n\n\n\nand tea ',
      icon: 'identicon',
    })
    expect(a.servers.views.view(room)?.about).toEqual({
      text: 'Monthly books\n\nand tea',
      icon: 'identicon',
    })
    await pump(
      clock,
      () => b.servers.views.view(room)?.about.icon === 'identicon',
      'b sees the icon'
    )
    expect(b.servers.views.view(room)?.about.text).toBe('Monthly books\n\nand tea')
    await a.servers.emitter.setAbout(room, { text: null })
    expect(a.servers.views.view(room)?.about).toEqual({ text: null, icon: 'identicon' })
    expect(a.servers.sumOf(room).about as unknown).toEqual({ icon: 'identicon' })
    const refused = await b.servers.emitter.setAbout(room, { text: 'mine' }).then(
      () => 'ok',
      (e: Error) => e.message
    )
    expect(refused).toBe(CANT_TEXT)
  })
})

describe('the card between devices', () => {
  const SECRET = 'Members meet at nine'
  const tag = { kind: 'topics', audience: 'invite', tags: ['Jazz'] } satisfies Block
  const whole: PreviewLayout = {
    v: 1,
    blocks: [
      { kind: 'note', audience: 'members', text: SECRET },
      tag,
      { kind: 'online', audience: 'members' },
    ],
  }
  const shown: PreviewLayout = { v: 1, blocks: [tag] }
  type Emit = (room: string, t: string, ...rest: unknown[]) => Promise<string>
  const sumOf = (m: Member, room: string) =>
    (m.servers as unknown as { sumOf: (room: string) => { about: unknown } }).sumOf(room)
  const text = (x: unknown) =>
    JSON.stringify(x, (_k, v: unknown) =>
      v instanceof Uint8Array ? new TextDecoder().decode(v) : v
    )
  // Everything a device keeps: every record of every store of its database.
  const everything = async (m: Member) => {
    const db = m.store.db
    const out: string[] = []
    for (const name of Array.from(db.objectStoreNames))
      out.push(text(await db.getAll(name as 'events')))
    return out.join('\n')
  }
  const preview = (m: Member, room: string) => m.servers.views.view(room)?.about.preview

  test('an invitee is never sent and never stores the sections only members see', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const d = await makeMember(hub, 'Dave', clock)
    // Every message any device sends, by who it goes to, as it is before the session seals it.
    const sent = new Map<string, string[]>()
    const send = Session.prototype.send
    Session.prototype.send = function (msg) {
      const to = this.remote?.ik ?? ''
      sent.set(to, [...(sent.get(to) ?? []), text(msg)])
      return send.call(this, msg)
    }
    try {
      await a.node.addContact(await d.node.myCard())
      await pump(clock, () => d.node.contact(a.node.ik)?.state === 'incoming', 'request')
      await d.node.accept(a.node.ik)
      await pump(clock, () => a.node.contact(d.node.ik)?.state === 'mutual', 'mutual')
      const room = await a.servers.create('Readers')
      await joinWithCode(clock, a, room, b)
      await a.servers.emitter.setHistory(room, 'joined')
      // Dave is invited and waits: his device holds the room's state and has not joined.
      const real = (d.servers as unknown as { emit: Emit }).emit.bind(d.servers)
      ;(d.servers as unknown as { emit: Emit }).emit = (r, t, ...rest) =>
        t === 'join' ? Promise.reject(new Error('later')) : real(r, t, ...rest)
      await a.servers.codes.invite(room, d.node.ik)
      await pump(clock, () => d.servers.codes.invites().length === 1, 'dave sees the invite')
      await d.servers.codes.acceptInvite(room)
      await pump(clock, () => d.servers.myMembership(room) === 'invite', 'dave invited')

      await a.servers.emitter.setAbout(room, {
        text: 'Books',
        preview: { before: initialPreview, layout: whole },
      })
      expect(preview(a, room)).toEqual({ revision: 1, layout: whole })
      const id = cardRef(sumOf(a, room).about)!
      expect(sumOf(a, room).about).toEqual({
        text: 'Books',
        preview: { revision: 1, layout: shown, members: id },
      })
      await pump(clock, () => preview(b, room)?.layout.blocks.length === 3, 'bob has the card')
      expect(preview(b, room)).toEqual({ revision: 1, layout: whole })
      expect(b.servers.views.view(room)?.about.partial).toBeUndefined()
      await pump(clock, () => cardRef(sumOf(d, room).about) === id, 'dave has the register')
      // Dave asks for the event by its id, as a changed app could.
      d.servers.sync.fetch(room, [id])
      for (let i = 0; i < 12; i += 1) await clock.advance(10_000)

      expect(sumOf(d, room).about).toEqual(sumOf(a, room).about)
      expect(p2pAbout(sumOf(d, room).about).preview).toEqual({ revision: 1, layout: shown })
      expect(preview(d, room)).toEqual({ revision: 1, layout: shown })
      expect(await d.store.db.get('events', id)).toBeUndefined()
      const kept = await everything(d)
      expect(kept).toContain('Jazz')
      expect(kept).not.toContain(SECRET)
      const toDave = (sent.get(d.node.ik) ?? []).join('\n')
      expect(toDave).toContain('Jazz')
      expect(toDave).not.toContain(SECRET)
      expect(toDave).not.toContain(`"t":"${CARD_KIND}"`)
      // The same taps do see it where it may go.
      expect((sent.get(b.node.ik) ?? []).join('\n')).toContain(SECRET)
      expect(await everything(b)).toContain(SECRET)

      // Once he is a member the whole card comes, though it was written before he joined.
      ;(d.servers as unknown as { emit: Emit }).emit = real
      await d.servers.codes.acceptInvite(room)
      await pump(clock, () => d.servers.myMembership(room) === 'join', 'dave joined')
      await pump(clock, () => preview(d, room)?.layout.blocks.length === 3, 'dave has the card')
      expect(preview(d, room)).toEqual({ revision: 1, layout: whole })
    } finally {
      Session.prototype.send = send
    }
  }, 120_000)

  test('a card of invite sections is one register write; member sections need a channel everyone views', async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Readers')
    await a.servers.emitter.setAbout(room, { preview: { before: initialPreview, layout: shown } })
    expect(sumOf(a, room).about).toEqual({ preview: { revision: 1, layout: shown } })
    expect(
      await a.store.db.getAllFromIndex(
        'events',
        'room_type_sort',
        IDBKeyRange.bound([room, CARD_KIND, ''], [room, CARD_KIND, '￿'])
      )
    ).toEqual([])
    const emit = (a.servers as unknown as { emit: Emit }).emit.bind(a.servers)
    for (const ch of a.servers.views.view(room)!.channels)
      await emit(room, 'chperm', () => ({
        ch: ch.id,
        subj: `r:${EVERYONE}`,
        allow: 0,
        deny: P.ViewChannel,
      }))
    const refused = await a.servers.emitter
      .setAbout(room, { preview: { before: preview(a, room)!, layout: whole } })
      .then(
        () => 'ok',
        (e: Error) => e.message
      )
    expect(refused).toBe(NO_CARD_CHANNEL)
    expect(preview(a, room)).toEqual({ revision: 1, layout: shown })
  })
})

describe('about after a lost device', () => {
  test('our about write holds while the server shows it, and lists by name', () => {
    const c = { text: 'Hi', icon: 'identicon' }
    const s = { ...emptySummary(), about: c as unknown as AclContent }
    expect(effectHolds('about', c, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('about', { text: 'Old' }, 'x', 'me', s, 0)).toBe(false)
    expect(actParts('about')).toEqual({ act: 'Change the server description and icon' })
  })

  test('a room colour reads only when it is a valid one', () => {
    const at = (color: unknown) =>
      roomColor({ ...emptySummary(), settings: { name: 'x', color } as unknown as AclContent })
    expect(at(0x112233)).toBe(0x112233)
    expect(at(-1)).toBeNull()
    expect(at(0x1000000)).toBeNull()
    expect(at('#112233')).toBeNull()
    expect(roomColor(emptySummary())).toBeNull()
  })
})
