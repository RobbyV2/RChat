import { describe, expect, test } from 'bun:test'
import {
  conflicting,
  parseTransfer,
  recordOf,
  signCheckpoint,
  signedBytes,
  type Checkpoint,
  type Transfer,
} from '../p2p/acl/checkpoint'
import { BOT, P, RULES_VERSION, type AclEv, type Cls, type Rec } from '../p2p/acl/rules'
import { rivalKey } from './p2p_net'
import { sameSummary } from '../p2p/acl/summary'
import { AclRoom, IMPL } from '../p2p/acl_room'
import { restoreForm, type Signed } from '../p2p/acl_room_checkpoint'
import { formOf } from '../p2p/acl/checkpoint'
import { genCase } from './acl_model_rules2/gen'
import { prodReplica, TestReplica } from './p2p_acl_world'
import { b64u } from '../p2p/canonical'
import { aclEvOf, claimedId2, signRevocation2, type WireV2 } from '../p2p/event_v2'
import { signDeviceCert2 } from '../p2p/acl/binding'
import { newKeyPair, sign, type KeyPair } from '../p2p/keys'
import { evalSummary } from './p2p_acl_world'
import { ServerWorld, type Who } from './p2p_server_world'

// Owner-signed checkpoints: a joiner adopts a transfer at once (no event decided), shows its
// state marked verifying, admits every event again in the background, and keeps it only if every
// record, admission state and the summary agree.

const seenOf = (p: { seen?: Record<string, number> }) => p.seen ?? {}

// A server where B (with Ban) bans T, then O lifts it, and V marks.
const universe = () => {
  const w = ServerWorld.create('O')
  w.channel('O')
  for (const n of ['B', 'T', 'V']) w.join('O', n)
  const role = w.ok('O', 'role_create', { pos: 3, bits: P.Ban }).id
  w.ok('O', 'assign', { to: w.who('B').a, role })
  const T = w.who('T').a
  w.ok('B', 'ban', p => ({ to: T, seen: seenOf(p) }), { to: T })
  const unban = w.ok('O', 'unban', { to: T }).id
  w.ok('V', 'mark')
  return { w, unban, T }
}

const signWith =
  (dk: KeyPair) =>
  (bytes: Uint8Array): string =>
    b64u(sign(dk.sk, bytes))

// A transfer of `room`'s current state, signed by `by` (a device key) for identity `ik`.
const transferOf = (
  room: AclRoom,
  wires: ReadonlyMap<string, WireV2>,
  ik: string,
  by: { dev: string; dk: KeyPair },
  impl = IMPL
): Transfer<WireV2> => {
  const s = room.checkpointForm(sigsOf(wires))!
  return seal(room.srv, s, wires, ik, by, impl)
}

const sigsOf = (wires: ReadonlyMap<string, WireV2>) =>
  Object.fromEntries([...wires].map(([id, w]) => [id, w.sig]))

const seal = (
  srv: string,
  { form, sum }: Signed,
  wires: ReadonlyMap<string, WireV2>,
  ik: string,
  by: { dev: string; dk: KeyPair },
  impl = IMPL
): Transfer<WireV2> => {
  const c: Omit<Checkpoint, 'sig'> = {
    v: 2,
    srv,
    frontier: form.frontier,
    count: form.count,
    recs: form.digests.recs,
    front: form.digests.front,
    hdrs: form.digests.hdrs,
    sum,
    impl,
    signer: ik,
    dev: by.dev,
  }
  return {
    cp: { ...c, sig: signWith(by.dk)(signedBytes(c)) },
    events: form.order.map(id => wires.get(id)!),
    ids: form.ids,
    recs: form.recs,
    packed: form.packed,
    front: form.front,
  }
}

// A transfer as it travels.
const wire = <T>(t: T): T => JSON.parse(JSON.stringify(t)) as T

const joiner = (w: ServerWorld) => new AclRoom(w.srv, { agreed: w.agreed, local: w.local })

const verifyAll = (r: AclRoom, now: number) => {
  for (;;) {
    const done = r.verifyStep(now, 3)
    if (done) return done
  }
}

describe('checkpoints', () => {
  test("in a server of rules 6 a joiner adopts a checkpoint only under the signing owner's hybrid key its genesis entry names", () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    w.channel('O')
    w.join('O', 'M')
    w.ok('M', 'mark')
    const O = w.who('O')
    const base = transferOf(w.room, w.wires, O.a, O)
    expect(joiner(w).adoptCheckpoint(wire(base))).toBe('sig')
    const { sig: _s, isig: _i, ikh: _k, ...body } = base.cp
    const rival = rivalKey(O.ik, newKeyPair())
    const forged = { ...base.cp, isig: b64u(rival.signs(signedBytes(body))), ikh: b64u(rival.key) }
    expect(joiner(w).adoptCheckpoint(wire({ ...base, cp: forged }))).toBe('sig')
    const j = joiner(w)
    expect(
      j.adoptCheckpoint(wire({ ...base, cp: signCheckpoint(body, O, RULES_VERSION) }))
    ).toBeNull()
    expect(verifyAll(j, w.now).state).toBe('verified')
  })

  test('checkpoint: a joiner adopts at once from the packed states, shows the frontier state, and background verification agrees', () => {
    const { w } = universe()
    const O = w.who('O')
    const t = wire(transferOf(w.room, w.wires, O.a, O))
    const j = joiner(w)
    expect(j.adoptCheckpoint(t)).toBeNull()
    expect(j.verifyState()).toBe('verifying')
    expect(sameSummary(j.summary(), w.room.summary())).toBe(true)
    expect(evalSummary(j.r.state())).toBe(evalSummary(w.room.r.state()))
    const done = verifyAll(j, w.now)
    expect(done.state).toBe('verified')
    expect(done.refused).toEqual([])
    expect(done.fresh.map(f => f.id).sort()).toEqual([...t.ids])
    expect(j.verifyState()).toBe('verified')
    expect(evalSummary(j.r.state())).toBe(evalSummary(w.room.r.state()))
    expect(sameSummary(j.summary(), w.room.summary())).toBe(true)
  })

  test("checkpoint: a lying owner's transfer shows a wrong state until verification ends, then it is discarded and the signing device reported", () => {
    const { w, unban, T } = universe()
    const O = w.who('O')
    const honest = transferOf(w.room, w.wires, O.a, O)
    // The liar records the unban below the ban (T stays banned) and signs what its lie evaluates.
    const liar = joiner(w)
    for (const id of w.room.r.order) {
      const rec = w.room.r.rec(id)
      const lie: Rec = id === unban ? { ...recFields(rec), k: BOT, local: rec.local } : rec
      liar.r.restore(w.room.r.ev(id), lie)
    }
    const lie = wire(transferOf(liar, w.wires, O.a, O))
    const j = joiner(w)
    expect(j.adoptCheckpoint(lie)).toBeNull()
    expect(membership(j, T)).toBe('ban')
    expect(membership(w.room, T)).not.toBe('ban')
    const done = verifyAll(j, w.now)
    expect(done.state).toMatchObject({ mismatch: { signer: O.a, dev: O.dev } })
    expect(lie.ids).toContain((done.state as { mismatch: { first: string } }).mismatch.first)
    expect(membership(j, T)).not.toBe('ban')
    expect(evalSummary(j.r.state())).toBe(evalSummary(w.room.r.state()))
    // Two checkpoints for one frontier that differ are no evidence by themselves.
    expect(conflicting(honest.cp, lie.cp)).toBe(true)
    const j2 = joiner(w)
    expect(j2.adoptCheckpoint(wire(honest))).toBeNull()
    expect(verifyAll(j2, w.now).state).toBe('verified')
    // Signed with another evaluator version: not taken (records may differ without a lie).
    expect(joiner(w).adoptCheckpoint(wire(transferOf(w.room, w.wires, O.a, O, IMPL + 1)))).toBe(
      'impl'
    )
  })

  test('checkpoint: two honest replicas that admitted concurrent events in opposite orders build the same signed digests, and each verifies the other', () => {
    const w = ServerWorld.create('O')
    w.channel('O')
    for (const n of ['B', 'T', 'V']) w.join('O', n)
    const at = w.room.plan({ t: 'mark', L: 'a', a: w.who('O').a, dev: w.who('O').dev }).ap
    // Two branches from one position: O makes a role and kicks T; B and V mark.
    const a1 = w.build('O', 'role_create', { pos: 2, bits: 0 }, { ap: at })
    const b1 = w.build('B', 'mark', {}, { ap: at })
    w.receive(a1.id, a1.wire)
    w.receive(b1.id, b1.wire)
    const T = w.who('T').a
    const a2 = w.build('O', 'kick', p => ({ to: T, seen: seenOf(p) }), { to: T, ap: [a1.id] })
    const b2 = w.build('V', 'mark', {}, { ap: [b1.id] })
    const A = [...w.acl.map(it => it.id)]
    const before = A.filter(id => id !== a1.id && id !== b1.id)
    const rA = joiner(w)
    const rB = joiner(w)
    const feed = (r: AclRoom, ids: string[]) => {
      for (const id of ids) {
        const out = r.receiveAcl(id, w.wires.get(id) as never, Infinity)
        expect(out.s).toBe('A')
      }
    }
    w.wires.set(a2.id, a2.wire)
    w.wires.set(b2.id, b2.wire)
    feed(rA, [...before, a1.id, a2.id, b1.id, b2.id])
    feed(rB, [...before, b1.id, b2.id, a1.id, a2.id])
    expect(rA.r.order.join()).not.toBe(rB.r.order.join())
    const O = w.who('O')
    const TA = transferOf(rA, w.wires, O.a, O)
    const TB = transferOf(rB, w.wires, O.a, O)
    expect([TA.cp.recs, TA.cp.front, TA.cp.sum]).toEqual([TB.cp.recs, TB.cp.front, TB.cp.sum])
    const jA = joiner(w)
    expect(jA.adoptCheckpoint(wire(TA))).toBeNull()
    expect(verifyAll(jA, w.now).state).toBe('verified')
    const jB = joiner(w)
    expect(jB.adoptCheckpoint(wire(TB))).toBeNull()
    expect(verifyAll(jB, w.now).state).toBe('verified')
  })

  test("checkpoint: a non-owner's checkpoint, a bad signature, records or states that don't match, or a device not live for the owner is refused", () => {
    const { w } = universe()
    const O = w.who('O')
    const B = w.who('B')
    const adopt = (t: unknown) => joiner(w).adoptCheckpoint(wire(t))
    expect(adopt(transferOf(w.room, w.wires, B.a, B))).toBe('signer')
    const t = transferOf(w.room, w.wires, O.a, O)
    expect(adopt({ ...t, cp: { ...t.cp, count: t.cp.count + 1 } })).toBe('sig')
    const recs = t.recs.map((r, i) =>
      i === 3 ? { ...r, cls: (r.cls === 'D' ? 'G' : 'D') as Cls } : r
    )
    expect(adopt({ ...t, recs })).toBe('records')
    const packed = t.packed.map((p, i) => (i === 5 ? { ...p, v: [...p.v, 1] } : p))
    expect(adopt({ ...t, packed })).toBe('records')
    expect(adopt({ ...t, front: { ...t.front, X: [...t.front.X, 1] } })).toBe('front')
    expect(adopt({ ...t, cp: { ...t.cp, v: 3 } })).toBe('shape')
    expect(parseTransfer({ ...t, extra: 1 })).not.toBeNull()
    // A key that is no device of the owner signs: the signature verifies, the device isn't live.
    const dk = newKeyPair()
    const stranger = { dev: b64u(dk.pk), dk }
    expect(adopt(transferOf(w.room, w.wires, O.a, stranger))).toBe('device')
    // A device of the owner's, revoked before the frontier.
    const O2 = w.device('O', 'O2')
    w.addDevice('O2')
    expect(adopt(transferOf(w.room, w.wires, O.a, O2))).toBeNull()
    revoke(w, O, O2)
    expect(adopt(transferOf(w.room, w.wires, O.a, O2))).toBe('device')
    expect(adopt(transferOf(w.room, w.wires, O.a, O))).toBeNull()
    // A refused transfer leaves the room empty.
    const j = joiner(w)
    expect(j.adoptCheckpoint(wire({ ...t, packed }))).toBe('records')
    expect(j.r.order).toEqual([])
    expect(recordOf(w.room.r.rec(t.ids[3]))).not.toEqual(recs[3])
  })

  test('verdicts reached while verifying are provisional and decided again afterwards', () => {
    const { w, T } = universe()
    const O = w.who('O')
    const t = wire(transferOf(w.room, w.wires, O.a, O))
    const j = joiner(w)
    expect(j.adoptCheckpoint(t)).toBeNull()
    // While verifying: a mark is admitted, provisionally; a message is stored, provisionally.
    const m = w.ok('V', 'mark')
    const out = j.receiveAcl(m.id, m.wire as never, w.now)
    expect(out).toMatchObject({ s: 'A', prov: true })
    const msg = w.ok('V', 'msg', { body: 'hi', ch: 'AAAAAAAAAAA' })
    expect(j.receiveContent(msg.id, msg.wire as never, w.now).s).toBe('C')
    // A ban of no one B has seen, past its rate: refused, provisionally, if refused.
    const b = w.post('B', 'ban', p => ({ to: 'nobody', seen: seenOf(p) }), { to: 'nobody' })
    const rb = j.receiveAcl(b.id, b.wire as never, w.now)
    if (rb.s === 'R') expect(rb.prov).toBe(true)
    expect(j.evalOut()).toBeNull()
    const done = verifyAll(j, w.now)
    expect(done.state).toBe('verified')
    expect(done.fresh.map(f => f.id)).toContain(m.id)
    expect(j.r.admitted(m.id)).toBe(true)
    expect(j.summary().members[T]?.m).toBe(w.room.summary().members[T]?.m)
    // After verification verdicts are final again.
    const m2 = w.ok('B', 'mark')
    expect('prov' in j.receiveAcl(m2.id, m2.wire as never, w.now)).toBe(false)
    expect(evalSummary(j.r.state())).toBe(evalSummary(w.room.r.state()))
  })
})

describe('what a transfer itself can not vouch for', () => {
  test("a device the owner's identity key never certified signs, its introduction recorded as admitted: refused", () => {
    const { w } = universe()
    const O = w.who('O')
    const X = w.device('O', 'X')
    const real = w.addDevice('X')
    const e = real.wire.ev
    // The same introduction with a certificate another key signed, in its place.
    const forged = w.build(
      'X',
      'device_add',
      { dcert: signDeviceCert2(newKeyPair(), w.srv, O.a, X.dev, e.iprev) },
      { seq: e.seq, ap: e.ap, iprev: e.iprev, ts: e.ts }
    )
    const liar = joiner(w)
    for (const id of w.room.r.order)
      liar.r.restore(
        id === real.id ? aclEvOf(forged.id, forged.wire) : w.room.r.ev(id),
        w.room.r.rec(id)
      )
    const wires = new Map(w.wires).set(forged.id, forged.wire)
    expect(joiner(w).adoptCheckpoint(wire(transferOf(liar, wires, O.a, X)))).toBe('device')
    expect(joiner(w).adoptCheckpoint(wire(transferOf(w.room, w.wires, O.a, X)))).toBeNull()
  })

  test("a wire's signature changed on the way is refused; one the signer vouched for is its lie", () => {
    const { w } = universe()
    const O = w.who('O')
    const k = w.room.r.order.length - 2
    const id = w.room.r.order[k]
    const bent = (x: WireV2): WireV2 => ({
      ...x,
      sig: (x.sig[0] === 'A' ? 'B' : 'A') + x.sig.slice(1),
    })
    // A relay changes it: the records digest the owner signed takes every signature.
    const t = wire(transferOf(w.room, w.wires, O.a, O))
    t.events[k] = bent(t.events[k])
    expect(claimedId2(t.events[k])).toBe(id)
    expect(joiner(w).adoptCheckpoint(t)).toBe('records')
    // The owner signs over it: verification finds the wire fails, and the signer answers for it.
    const wires = new Map(w.wires).set(id, bent(w.wires.get(id)!))
    const j = joiner(w)
    expect(j.adoptCheckpoint(wire(transferOf(w.room, wires, O.a, O)))).toBeNull()
    const done = verifyAll(j, w.now)
    expect(done.state).toEqual({ mismatch: { signer: O.a, dev: O.dev, first: id } })
    expect(done.refused).toContain(id)
  })
})

describe('provisional verdicts of a lying checkpoint', () => {
  test('an arrival the lie admits is refused once verified; one it refuses is admitted when offered again', () => {
    const { w, unban, T } = universe()
    const O = w.who('O')
    const liar = joiner(w)
    for (const id of w.room.r.order) {
      const rec = w.room.r.rec(id)
      liar.r.restore(
        w.room.r.ev(id),
        id === unban ? { ...recFields(rec), k: BOT, local: rec.local } : rec
      )
    }
    const j = joiner(w)
    expect(j.adoptCheckpoint(wire(transferOf(liar, w.wires, O.a, O)))).toBeNull()
    // Against the lie T is banned: lifting it again is admitted, letting T back in is not.
    const lift = w.build('O', 'unban', { to: T })
    expect(j.receiveAcl(lift.id, lift.wire as never, w.now)).toMatchObject({ s: 'A', prov: true })
    const back = w.build('B', 'add', { to: T })
    const first = j.receiveAcl(back.id, back.wire as never, w.now)
    expect(first).toMatchObject({ s: 'R', prov: true })
    const done = verifyAll(j, w.now)
    expect(done.state).toMatchObject({ mismatch: { signer: O.a, dev: O.dev } })
    expect(done.refused).toContain(lift.id)
    expect(j.r.admitted(lift.id)).toBe(false)
    expect(j.receiveAcl(back.id, back.wire as never, w.now).s).toBe('A')
  })
})

// Every fourth generated universe (plain and equivocating): the form restored into a fresh
// replica evaluates as the replica it came from, and a replica that admits the same events in
// another order builds the same form.
describe('checkpoints of generated universes', () => {
  // Admitted events in another order that keeps parents first: the ready event with the highest id.
  const otherOrder = (evs: readonly AclEv[]) => {
    const left = new Map(evs.map(e => [e.id, e]))
    const done = new Set<string>()
    const out: AclEv[] = []
    while (left.size) {
      let pick: AclEv | undefined
      for (const e of left.values())
        if (e.ap.every(p => done.has(p) || !left.has(p)) && (!pick || e.id > pick.id)) pick = e
      left.delete(pick!.id)
      done.add(pick!.id)
      out.push(pick!)
    }
    return out
  }
  test('adoption reproduces the evaluation and verification in another order agrees', () => {
    let n = 0
    for (let s = 4; s <= 240; s += 4)
      for (const mw of [
        genCase(s).w,
        genCase(1_000_000 + s, { equivocation: true, maxAdv: 14 }).w,
      ]) {
        const prod = prodReplica(mw)
        if (prod.acl.headerIds().size || prod.acl.ix.n < 2) continue
        const form = wire(
          formOf(
            prod.acl,
            id => prod.rec(id),
            id => `s${id}`
          )
        )
        const evs = prod.order.filter(id => prod.indexed(id)).map(id => prod.ev(id))
        const r = new TestReplica()
        expect(restoreForm(r, evs, form)).toBe(true)
        expect(evalSummary(r.state())).toBe(evalSummary(prod.state()))
        const v = new TestReplica()
        for (const e of otherOrder(evs)) v.receive(e)
        const again = formOf(
          v.acl,
          id => v.rec(id),
          id => `s${id}`
        )
        expect(again.digests).toEqual(form.digests)
        n++
      }
    expect(n).toBeGreaterThan(80)
  }, 600_000)
})

const recFields = (r: Rec) => ({
  k: r.k,
  cls: r.cls,
  self: r.self,
  exempt: r.exempt,
  depth: r.depth,
  epoch: r.epoch,
  ...(r.pool ? { pool: r.pool } : {}),
})

const membership = (r: AclRoom, ik: string) => r.summary().members[ik]?.m

const revoke = (w: ServerWorld, o: Who, d: Who) =>
  w.ok(
    o.name,
    'device_revoke',
    p => {
      const seen = p.seen?.[d.dev] ?? 0
      return { ik: o.a, dk: d.dev, seen, rec: signRevocation2(o.ik, w.srv, d.dev, seen) }
    },
    { to: d.dev }
  )
