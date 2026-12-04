import { describe, expect, test } from 'bun:test'
import { RULES_TEXT_ONLY, RULES_VERSION } from '../p2p/acl/rules'
import { b64u, concat, utf8 } from '../p2p/canonical'
import { eventId2, eventIdBytes2, TAG_SIG2, validate2, type WireV2 } from '../p2p/event_v2'
import { identityTexts, newKeyPair, pinDigest, sign } from '../p2p/keys'
import { rivalKey } from './p2p_net'
import { signDeviceCert2 } from '../p2p/acl/binding'
import { ServerWorld } from './p2p_server_world'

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
})
