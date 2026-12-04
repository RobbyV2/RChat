import { describe, expect, test } from 'bun:test'
import { RULES_NEXT, RULES_TEXT_ONLY, RULES_VERSION } from '../p2p/acl/rules'
import { b64u, concat, utf8 } from '../p2p/canonical'
import {
  eventId2,
  eventIdBytes2,
  headerOf,
  ownRevocation,
  ownRotation,
  revokeInput,
  signRevocation2,
  signRevocation6,
  signUpgrade,
  TAG_SIG2,
  upgradeInput,
  upgradeSigOk,
  validate2,
  type WireV2,
} from '../p2p/event_v2'
import { identityTexts, newKeyPair, pinDigest, sign, type KeyPair } from '../p2p/keys'
import { rivalKey } from './p2p_net'
import { signDeviceCert2 } from '../p2p/acl/binding'
import { ServerWorld, type Who } from './p2p_server_world'

const signed = (w: WireV2) => concat(utf8(TAG_SIG2), eventIdBytes2(w.ev))
const CH = 'AAAAAAAAAAA'

describe('rules-6 control events', () => {
  test('carry the identity hybrid signature; content events and earlier rules carry none', () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    const s = w.ok('O', 'channel', { id: CH, name: 'general', kind: 'text', pos: 0 })
    expect(s.wire.ikh).toBe(identityTexts(w.who('O').ik).h)
    expect(typeof s.wire.isig).toBe('string')
    const { isig, ikh, ...bare } = s.wire
    void ikh
    expect(validate2(bare, w.srv, RULES_VERSION)).toEqual({ ok: false, why: 'signature' })
    const other = {
      ...s.wire,
      isig: b64u(rivalKey(w.who('O').ik, newKeyPair()).signs(signed(s.wire))),
    }
    expect(validate2(other, w.srv, RULES_VERSION)).toEqual({ ok: false, why: 'signature' })
    // Where the rules are unknown, one that comes is checked and kept; none is asked for.
    const unknown = validate2(s.wire, w.srv)
    expect(unknown.ok && unknown.wire.isig).toBe(isig)
    expect(validate2(other, w.srv).ok).toBe(false)
    expect(validate2(bare, w.srv).ok).toBe(true)
    // Earlier rules don't read it.
    const earlier = validate2(s.wire, w.srv, RULES_TEXT_ONLY)
    expect(earlier.ok && earlier.wire.isig).toBeUndefined()
    const msg = w.ok('O', 'msg', { body: 'hi', ch: CH })
    expect([msg.wire.isig, msg.wire.ikh]).toEqual([undefined, undefined])
  })

  test('a genesis is read under its own rules and carries no identity signature', () => {
    const g6 = ServerWorld.create('O', { rules: RULES_VERSION })
    const g4 = ServerWorld.create('O')
    const six = g6.wires.get(g6.srv)!
    const four = g4.wires.get(g4.srv)!
    expect([six.isig, six.ikh, six.ev.ikd, validate2(six, null).ok]).toEqual([
      undefined,
      undefined,
      undefined,
      true,
    ])
    expect([four.isig, validate2(four, null).ok]).toEqual([undefined, true])
    // A rules-6 genesis whose owner entry names no key digest is not admitted.
    const bad = ServerWorld.create('O', {
      rules: RULES_VERSION,
      owners: [{ ik: g6.who('O').a, dk: g6.who('O').dev }],
    })
    expect([g6.acl.length, bad.acl.length]).toEqual([1, 0])
  })

  test("an identity's control event under a rival hybrid key is refused at admission", () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    w.join('O', 'M')
    const M = w.who('M')
    const built = w.build('M', 'leave', p => ({ seen: p.seen ?? {} }))
    const rival = rivalKey(M.ik, newKeyPair())
    // A copy under the rival key changes the id: the core names the key's digest.
    const swapped = {
      ...built.wire,
      ikh: b64u(rival.key),
      isig: b64u(rival.signs(signed(built.wire))),
    }
    expect(validate2(swapped, w.srv, RULES_VERSION)).toEqual({ ok: false, why: 'signature' })
    // Someone who forged both of M's Ed25519 keys makes an event of their own under it: the wire
    // can't tell, admission refuses it, and M's own event is admitted after it.
    const ev = { ...built.wire.ev, ikd: pinDigest(rival.key) }
    const input = concat(utf8(TAG_SIG2), eventIdBytes2(ev))
    const forged: WireV2 = {
      ev,
      c: built.wire.c,
      sig: b64u(sign(M.dk.sk, input)),
      isig: b64u(rival.signs(input)),
      ikh: b64u(rival.key),
    }
    const forgedId = eventId2(ev)
    expect(validate2(forged, w.srv, RULES_VERSION).ok).toBe(true)
    expect(w.receive(forgedId, forged).s).toBe('R')
    expect(w.receive(built.id, built.wire).s).toBe('A')
    expect(w.sum.members[M.a].m).toBe('leave')
  })

  test('a device added under another key than its identity joined with is refused', () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    w.join('O', 'M')
    const M = w.who('M')
    const phone = w.device('M', 'M phone')
    const built = w.build('M phone', 'device_add', p => ({
      dcert: signDeviceCert2(M.ik, w.srv, M.a, phone.dev, p.iprev),
    }))
    const rival = rivalKey(M.ik, newKeyPair())
    const ev = { ...built.wire.ev, ikd: pinDigest(rival.key) }
    const input = concat(utf8(TAG_SIG2), eventIdBytes2(ev))
    const forged: WireV2 = {
      ev,
      c: built.wire.c,
      sig: b64u(sign(phone.dk.sk, input)),
      isig: b64u(rival.signs(input)),
      ikh: b64u(rival.key),
    }
    expect(w.receive(eventId2(ev), forged).s).toBe('R')
    expect(w.receive(built.id, built.wire).s).toBe('A')
    expect(w.sum.members[M.a].devs).toContain(phone.dev)
  })

  test('a genesis owner entry names its hybrid key digest, which its certificate covers', () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    const owner = (w.wires.get(w.srv)!.c as { owners: { ikd?: string }[] }).owners[0]
    expect(owner.ikd).toBe(identityTexts(w.who('O').ik).d)
    const four = ServerWorld.create('O')
    expect((four.wires.get(four.srv)!.c as { owners: { ikd?: string }[] }).owners[0].ikd).toBe(
      undefined
    )
  })

  // An event of `who` that someone holding both its Ed25519 keys makes under a rival hybrid key.
  const forged = (w: ServerWorld, who: Who, rival: ReturnType<typeof rivalKey>, ts: number) => {
    const built = w.build(who.name, 'mark', {}, { ts })
    const ev = { ...built.wire.ev, ikd: pinDigest(rival.key) }
    const input = concat(utf8(TAG_SIG2), eventIdBytes2(ev))
    return {
      ev,
      sig: b64u(sign(who.dk.sk, input)),
      isig: b64u(rival.signs(input)),
      ikh: b64u(rival.key),
    }
  }

  test('a revocation or rotation its identity posts is signed by the event; earlier rules sign the record itself', () => {
    for (const rules of [RULES_VERSION, RULES_NEXT]) {
      const w = ServerWorld.create('O', { rules })
      w.join('O', 'M')
      const M = w.who('M')
      const phone = w.device('M', 'M phone')
      w.addDevice('M phone')
      const bare = (p: { seen?: Record<string, number> }) => ({
        ik: M.a,
        dk: phone.dev,
        seen: p.seen?.[phone.dev] ?? -1,
      })
      const unsigned = w.post('M', 'device_revoke', bare, { to: phone.dev })
      const own = (p: { seen?: Record<string, number> }) =>
        ownRevocation(M.ik, w.srv, phone.dev, bare(p).seen, rules)
      if (rules === RULES_VERSION) {
        expect(unsigned.out.s).toBe('A')
        expect(Object.keys(unsigned.wire.c ?? {}).sort()).toEqual(['dk', 'ik', 'seen'])
        expect(w.sum.members[M.a].devs).not.toContain(phone.dev)
      } else {
        expect(unsigned.out).toEqual({ s: 'M', why: 'content' })
        expect(typeof w.ok('M', 'device_revoke', own, { to: phone.dev }).wire.c?.rec).toBe('string')
      }
      const rotate = (sig: boolean) => (p: { iprev?: string; seen?: Record<string, number> }) => {
        const c = { pcert: M.a, keep: [], seen: p.seen ?? {} }
        return sig ? ownRotation(M.ik, w.srv, M.dev, p.iprev, c, rules) : { ik: M.a, ...c }
      }
      const plain = w.post('M', 'primary_rotate', rotate(false))
      expect(plain.out.s).toBe(rules === RULES_VERSION ? 'A' : 'M')
      if (rules !== RULES_VERSION) w.ok('M', 'primary_rotate', rotate(true))
    }
  })

  test('a relayed revocation carries the identity hybrid signature and key the room pinned for it', () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    w.join('O', 'M')
    w.join('O', 'R')
    const M = w.who('M')
    const phone = w.device('M', 'M phone')
    w.addDevice('M phone')
    const seen = 1000
    const record = { ik: M.a, dk: phone.dev, seen }
    const rival = rivalKey(M.ik, newKeyPair())
    const relay = (c: Record<string, unknown>) => w.post('R', 'device_revoke', c)
    // Under a rival key: it verifies on the wire, and the room pinned another key.
    const rivalRec = b64u(rival.signs(revokeInput(w.srv, record)))
    expect(relay({ ...record, rec: rivalRec, rkh: b64u(rival.key) }).out).toEqual({
      s: 'R',
      why: 'auth',
    })
    // An Ed25519 record is the earlier rules' form.
    expect(relay({ ...record, rec: signRevocation2(M.ik, w.srv, phone.dev, seen) }).out).toEqual({
      s: 'M',
      why: 'content',
    })
    expect(w.sum.members[M.a].devs).toContain(phone.dev)
    const good = relay({ ...record, ...signRevocation6(M.ik, w.srv, phone.dev, seen) })
    expect(good.out.s).toBe('A')
    expect(w.sum.members[M.a].devs).not.toContain(phone.dev)
    // Where the rules are unknown, either form that verifies is read.
    expect(validate2(good.wire, w.srv).ok).toBe(true)
  })

  test("a proof's sides are each signed by their identity under the key the room pinned for it", () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION })
    w.join('O', 'M')
    const M = w.who('M')
    // M's device posts two control events at one position.
    const x = w.build('M', 'mark', {})
    const y = w.build('M', 'mark', {}, { ts: w.now + 5 })
    expect(w.receive(x.id, x.wire).s).toBe('A')
    const bare = (h: WireV2) => ({ ev: h.ev, sig: h.sig })
    expect(w.post('O', 'proof', { x: bare(x.wire), y: bare(y.wire) }).out).toEqual({
      s: 'M',
      why: 'content',
    })
    // Two events made under a rival key, as if M's device had equivocated: refused.
    const rival = rivalKey(M.ik, newKeyPair())
    const f1 = forged(w, M, rival, w.now + 7)
    const f2 = forged(w, M, rival, w.now + 9)
    expect(validate2({ ...f1, c: {} }, w.srv, RULES_VERSION).ok).toBe(true)
    expect(w.post('O', 'proof', { x: f1, y: f2 }).out).toEqual({ s: 'R', why: 'proof' })
    expect(w.room.r.state().F.get(M.dev)).toBeUndefined()
    // Messages are not signed by their identity: no side of a proof.
    w.channel('O')
    const m1 = w.build('M', 'msg', { body: 'a', ch: 'AAAAAAAAAAA' })
    const m2 = w.build('M', 'msg', { body: 'b', ch: 'AAAAAAAAAAA' })
    expect(w.post('O', 'proof', { x: headerOf(m1.wire), y: headerOf(m2.wire) }).out).toEqual({
      s: 'M',
      why: 'content',
    })
    const proof = w.ok('O', 'proof', { x: headerOf(x.wire), y: headerOf(y.wire) })
    expect(proof.out.s).toBe('A')
    expect(w.room.r.state().F.get(M.dev)).toBe(x.wire.ev.seq)
  })

  test("an upgrade carries each other genesis owner's hybrid countersignature under its genesis key", () => {
    const w = ServerWorld.create('O', { rules: RULES_VERSION, coOwners: ['P'] })
    const P: Who = w.who('P')
    const g = { note: 'the new server' }
    const up = (sig: unknown) => w.post('O', 'upgrade', { g, sigs: { [P.a]: sig } })
    expect(up(signUpgrade(P.ik, w.srv, g, RULES_NEXT)).out).toEqual({ s: 'M', why: 'content' })
    const rival = rivalKey(P.ik, newKeyPair())
    const rivalSig = { s: b64u(rival.signs(upgradeInput(w.srv, g))), k: b64u(rival.key) }
    expect(upgradeSigOk(P.a, w.srv, g, rivalSig, RULES_VERSION)).toBe(true)
    expect(up(rivalSig).out).toEqual({ s: 'R', why: 'auth' })
    expect(w.sum.upgraded).toBe(false)
    const good = up(signUpgrade(P.ik, w.srv, g, RULES_VERSION))
    expect(good.out.s).toBe('A')
    expect(w.sum.upgraded).toBe(true)
    // Each form only under its own rules; either where they are unknown.
    const other: KeyPair = P.ik
    const classic = signUpgrade(other, w.srv, g, RULES_NEXT)
    const hybrid = signUpgrade(other, w.srv, g, RULES_VERSION)
    expect([
      upgradeSigOk(P.a, w.srv, g, classic, RULES_NEXT),
      upgradeSigOk(P.a, w.srv, g, classic, RULES_VERSION),
      upgradeSigOk(P.a, w.srv, g, hybrid, RULES_NEXT),
      upgradeSigOk(P.a, w.srv, g, classic),
      upgradeSigOk(P.a, w.srv, g, hybrid),
    ]).toEqual([true, false, false, true, true])
  })
})
