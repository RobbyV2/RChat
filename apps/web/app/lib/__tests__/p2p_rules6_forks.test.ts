import { describe, expect, test } from 'bun:test'
import { RULES_NEXT, RULES_VERSION } from '../p2p/acl/rules'
import { SEAL } from '../p2p/event_v2'
import { ServerWorld, type Over } from './p2p_server_world'

// A device's own fork, in a room of rules 6, needs what its identity signed: control events,
// seals, and the content seals vouch for. A message a seal leaves out is hidden, its device not
// blamed; unsealed messages that disagree decide nothing.

const CH = 'AAAAAAAAAAA'

const room = (rules = RULES_VERSION) => {
  const w = ServerWorld.create('O', { rules })
  w.channel('O')
  w.join('O', 'M')
  const say = (body: string, over: Over = {}) => w.build('M', 'msg', { body, ch: CH }, over)
  const seal = (over: Over = {}) => w.build('M', SEAL, {}, over)
  const take = (...evs: { id: string; wire: Parameters<ServerWorld['receive']>[1] }[]) =>
    evs.map(e => w.receive(e.id, e.wire).s)
  const why = (r: { display: ServerWorld['room']['display'] }, id: string) =>
    r.display([id])[0]?.hidden?.why ?? null
  const shown = (id: string) => why(w.room, id)
  return { w, say, seal, take, shown, why }
}

describe('rules-6 forks', () => {
  test('an ordinary chain: what a seal covers shows, and nothing is dropped', () => {
    const { w, say, seal, take, shown } = room()
    const m1 = say('one')
    expect(take(m1)).toEqual(['C'])
    const m2 = say('two')
    expect(take(m2)).toEqual(['C'])
    const s = seal()
    expect(take(s)).toEqual(['C'])
    expect([shown(m1.id), shown(m2.id)]).toEqual([null, null])
    expect(w.room.drops().content).toEqual([])
  })

  test('a message at a sealed place the seal leaves out is hidden, and its device is not forked', () => {
    const { w, say, seal, take, shown } = room()
    const m1 = say('real')
    const at = { seq: m1.wire.ev.seq, ...(m1.wire.ev.cprev ? { cprev: m1.wire.ev.cprev } : {}) }
    const forged = say('forged', { ...at, ts: m1.wire.ev.ts + 1 })
    expect(take(m1, forged)).toEqual(['C', 'C'])
    // Unsealed, they decide nothing: both show, pending.
    expect([shown(m1.id), shown(forged.id)]).toEqual([null, null])
    expect(take(seal({ cprev: m1.id, seq: m1.wire.ev.seq + 1 }))).toEqual(['C'])
    expect([shown(m1.id), shown(forged.id)]).toEqual([null, 'excluded'])
    const m3 = say('after', { cprev: w.contents.at(-1)!.id })
    expect(take(m3)).toEqual(['C'])
    expect(shown(m3.id)).toBeNull()
    // Storage keeps them all: nothing proves a fork.
    expect(w.room.drops().content).toEqual([])
    // Built on the one left out: left out too.
    const child = say('on the forged one', { cprev: forged.id, seq: m3.wire.ev.seq + 5 })
    expect(take(child)).toEqual(['C'])
    expect(shown(child.id)).toBe('excluded')
  })

  test('earlier rules: two messages at one place fork the device', () => {
    const { say, take, shown } = room(RULES_NEXT)
    const m1 = say('real')
    const forged = say('forged', { seq: m1.wire.ev.seq, ts: m1.wire.ev.ts + 1 })
    expect(take(m1, forged)).toEqual(['C', 'C'])
    expect([shown(m1.id), shown(forged.id)]).toEqual(['fork', 'fork'])
  })

  test('a seal ahead of what it covers decides only as far as the chain is held', () => {
    const { say, seal, take, shown } = room()
    const m1 = say('one')
    expect(take(m1)).toEqual(['C'])
    const m2 = say('two', { cprev: m1.id })
    const s = seal({ cprev: m2.id, seq: m2.wire.ev.seq + 1 })
    const forged = say('forged', { seq: m2.wire.ev.seq, cprev: m1.id, ts: m2.wire.ev.ts + 1 })
    // The seal first: its chain stops at a gap, so the forged one is not decided.
    expect(take(s, forged)).toEqual(['C', 'C'])
    expect(shown(forged.id)).toBeNull()
    // The gap filled: the seal fixes that place, and m2 holds it.
    expect(take(m2)).toEqual(['C'])
    expect([shown(m1.id), shown(m2.id), shown(forged.id)]).toEqual([null, null, 'excluded'])
  })

  test('a message against its device’s control event is left out, not a fork', () => {
    const { w, say, take, shown } = room()
    const m1 = say('one')
    expect(take(m1)).toEqual(['C'])
    // Placed where the device's control event isn't held, at a seq past it.
    const before = w.plan('M', 'msg').ap
    const mark = w.ok('M', 'mark')
    const forged = say('forged', { seq: mark.wire.ev.seq + 1, ap: before, ts: mark.wire.ev.ts + 1 })
    expect(take(forged)).toEqual(['C'])
    const m2 = say('two', { cprev: m1.id })
    expect(take(m2)).toEqual(['C'])
    expect([shown(m1.id), shown(forged.id), shown(m2.id)]).toEqual([null, 'excluded', null])
  })

  test('two seals of the device that contradict each other fork it where they part, and storage keeps the pair', () => {
    const { w, say, seal, take, shown } = room()
    const m1 = say('one')
    expect(take(m1)).toEqual(['C'])
    const a2 = say('two', { cprev: m1.id })
    const sa = seal({ cprev: a2.id, seq: a2.wire.ev.seq + 1 })
    const b2 = say('other two', { cprev: m1.id, seq: a2.wire.ev.seq, ts: a2.wire.ev.ts + 1 })
    const sb = seal({ cprev: b2.id, seq: a2.wire.ev.seq + 1, ts: a2.wire.ev.ts + 2 })
    expect(take(a2, sa, b2, sb)).toEqual(['C', 'C', 'C', 'C'])
    expect(shown(m1.id)).toBeNull()
    for (const x of [a2, b2, sa, sb]) expect(shown(x.id)).not.toBeNull()
    expect([shown(a2.id), shown(b2.id)]).toEqual(['fork', 'fork'])
    const dropped = new Set(w.room.drops().content)
    expect(dropped.has(a2.id) && dropped.has(b2.id)).toBe(false)
    expect(dropped.has(m1.id)).toBe(false)
  })

  test('a cold start reads the same', () => {
    const { w, say, seal, take, shown, why } = room()
    const m1 = say('real')
    const forged = say('forged', { seq: m1.wire.ev.seq, ts: m1.wire.ev.ts + 1 })
    const s = seal({ cprev: m1.id, seq: m1.wire.ev.seq + 1 })
    expect(take(m1, forged, s)).toEqual(['C', 'C', 'C'])
    const { r } = w.restore()
    expect([why(r, m1.id), why(r, forged.id)]).toEqual([shown(m1.id), shown(forged.id)])
    expect(why(r, forged.id)).toBe('excluded')
  })

  for (const kind of ['redact', 'list', 'range'] as const) {
    test(`a ${kind} takes effect only when a seal reaches it, including across a gap`, () => {
      const { w, say, take, shown, why } = room()
      const m = say('keep until sealed')
      expect(take(m)).toEqual(['C'])
      const ch = CH
      const rem =
        kind === 'redact'
          ? w.build('O', 'redact', { ch, target: m.id })
          : w.build(
              'O',
              'purge',
              kind === 'list' ? { ch, ids: [m.id] } : { ch, range: { to: m.wire.ev.ts } }
            )
      expect(take(rem)).toEqual(['C'])
      const target = () => w.room.purgeable([m.id])
      expect(shown(m.id)).toBeNull()
      expect(target()).toMatchObject({ causes: [], other: [] })
      const gap = w.build('O', 'msg', { ch, body: 'later' })
      const seal = w.build('O', SEAL, {}, { seq: gap.wire.ev.seq + 1, cprev: gap.id })
      expect(take(seal)).toEqual(['C'])
      expect(shown(m.id)).toBeNull()
      expect(take(gap)).toEqual(['C'])
      expect(shown(m.id)).toBe('redacted')
      expect(target().causes).toMatchObject([{ id: rem.id, kind: 'redact' }])
      expect(why(w.restore().r, m.id)).toBe('redacted')
    })
  }

  test('a redaction purges only once its device’s seal vouches for it', () => {
    const { w, say, seal, take } = room()
    const m1 = say('mine')
    expect(take(m1)).toEqual(['C'])
    const r = w.build('M', 'redact', { target: m1.id, ch: CH })
    expect(take(r)).toEqual(['C'])
    const kinds = () => w.room.purgeable([m1.id]).causes.map(c => c.kind)
    expect(kinds()).toEqual([])
    expect(take(seal())).toEqual(['C'])
    expect(kinds()).toEqual(['self'])
  })
})
