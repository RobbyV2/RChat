// Signed events: format 1 (conversations) and format 2 (servers), as p2p/event_v1.ts and
// p2p/event_v2.ts build and check them.
import { isRecord } from '../../app/lib/bytes'
import { signDeviceCert2 } from '../../app/lib/p2p/acl/binding'
import { RULES_NEXT, RULES_TEXT_ONLY, RULES_VERSION } from '../../app/lib/p2p/acl/rules'
import { b64u, concat, utf8 } from '../../app/lib/p2p/canonical'
import type { Content } from '../../app/lib/p2p/content'
import {
  authorizeTarget,
  buildEvent,
  claimedId,
  effTsOf,
  eventIdBytes,
  isLate,
  redacted,
  sortKeyOf,
  TAG_EVENT,
  TAG_SIG,
  targetOf,
  validate,
  type Core,
  type RoomAuth,
  type Wire,
} from '../../app/lib/p2p/event_v1'
import {
  aclEvOf,
  claimedId2,
  contentEvOf,
  eventIdBytes2,
  headerOf,
  headerOk,
  identitySigned,
  ownRevocation,
  ownRotation,
  revokeInput,
  SEAL,
  sigJobs,
  signRevocation2,
  signRevocation6,
  signRotation2,
  signUpgrade,
  TAG_EVENT2,
  TAG_REVOKE,
  TAG_ROTATE,
  TAG_SIG2,
  TAG_UPGRADE,
  unsigned2,
  upgradeInput,
  upgradeSigOk,
  validate2,
  type WireV2,
} from '../../app/lib/p2p/event_v2'
import { hybridSign, keyId, sign, signCert, signRevocation } from '../../app/lib/p2p/keys'
import { newerEvent, refusedFor } from '../../app/lib/p2p/refused'
import type { Who } from '../../app/lib/__tests__/p2p_server_world'
import { AT, bytesOfName, digestOf, hex, id, key } from './fixed'
import { CH, fixedWorld, type FixedWorld } from './world'

const withEv = <T extends { ev: object }>(w: T, change: Record<string, unknown>): T => ({
  ...w,
  ev: { ...w.ev, ...change },
})

const resigned = (w: Wire, dk: Uint8Array): Wire => ({
  ...w,
  sig: b64u(sign(dk, concat(utf8(TAG_SIG), eventIdBytes(w.ev)))),
})

const noDigest = (w: WireV2): WireV2 => {
  const { ikd: _d, ...ev } = w.ev
  return { ...w, ev }
}

const resigned2 = (w: WireV2, dk: Uint8Array): WireV2 => ({
  ...w,
  sig: b64u(sign(dk, concat(utf8(TAG_SIG2), eventIdBytes2(w.ev)))),
})

const v1 = () => {
  const vera = { ik: key('ik vera'), dk: key('dk vera 1') }
  const phone = { ik: key('ik vera'), dk: key('dk vera 2') }
  const bob = { ik: key('ik bob'), dk: key('dk bob 1') }
  const mallory = { ik: key('ik mallory'), dk: key('dk mallory 1') }
  const V = keyId(vera.ik.pk)
  const B = keyId(bob.ik.pk)
  const room = digestOf('room dm')
  const certs = {
    [V]: {
      certs: [signCert(vera.ik, vera.dk.pk, AT, 'Browser')],
      revocations: [signRevocation(vera.ik, keyId(phone.dk.pk), AT + 100)],
    },
    [B]: { certs: [signCert(bob.ik, bob.dk.pk, AT, 'Browser')], revocations: [] },
  }
  const auth: RoomAuth = { room, members: [V, B], devices: ik => certs[ik] ?? null }
  const first = buildEvent(vera, room, 'msg', { body: 'hello' }, [], 0, AT + 1)
  const second = buildEvent(
    bob,
    room,
    'msg',
    { body: 'hi', reply: first.id },
    [first.id],
    1,
    AT + 2
  )
  const edit = buildEvent(
    vera,
    room,
    'edit',
    { target: first.id, body: 'hello!' },
    [second.id],
    2,
    AT + 3
  )
  const react = buildEvent(
    bob,
    room,
    'react',
    { target: first.id, key: '\u{1f44d}', on: true },
    [edit.id],
    3,
    AT + 4
  )
  const redact = buildEvent(bob, room, 'redact', { target: second.id }, [react.id], 4, AT + 5)
  const call = buildEvent(
    vera,
    room,
    'call',
    { id: b64u(bytesOfName('call', 16)), video: false, outcome: 'missed' },
    [redact.id],
    5,
    AT + 6
  )
  const merge = buildEvent(vera, room, 'move', {}, [call.id, redact.id], 6, AT + 7)
  const newer = buildEvent(
    vera,
    room,
    'sticker' as never,
    { pack: 'x' } as Content,
    [merge.id],
    7,
    AT + 8
  )
  const before = buildEvent(phone, room, 'msg', { body: 'from the phone' }, [merge.id], 7, AT + 50)
  const after = buildEvent(
    phone,
    room,
    'msg',
    { body: 'after it was revoked' },
    [merge.id],
    7,
    AT + 101
  )
  const stranger = buildEvent(mallory, room, 'msg', { body: 'let me in' }, [merge.id], 7, AT + 9)
  const elsewhere = buildEvent(vera, digestOf('room other'), 'msg', { body: 'x' }, [], 0, AT)
  const many = Array.from({ length: 11 }, (_, i) => digestOf(`prev ${i}`))
  const extraCore: Core = { ...first.wire.ev, flags: 3 } as Core
  const withExtra = resigned({ ev: extraCore, c: first.wire.c, sig: '' }, vera.dk.sk)
  const v3: Wire = resigned(withEv(first.wire, { v: 3 }), vera.dk.sk)

  const cases: [string, unknown][] = [
    ['a first message', first.wire],
    ['a reply', second.wire],
    ['an edit', edit.wire],
    ['a reaction', react.wire],
    ['a redaction', redact.wire],
    ['a call', call.wire],
    ['two parents', merge.wire],
    ['a type this version does not know', newer.wire],
    ['redacted: the content is gone', redacted(second.wire)],
    ['an unknown field beside the event', { ...first.wire, hint: { x: 1 } }],
    ['an unknown signed field in the core', withExtra],
    ['an unknown unsigned field in the core', withEv(first.wire, { flags: 3 })],
    ['a newer format', v3],
    ['a newer format that is otherwise malformed', { ev: { v: 9 }, c: null, sig: '' }],
    ['a format that is no integer', withEv(first.wire, { v: 2.5 })],
    ['format 0', withEv(first.wire, { v: 0 })],
    ['by a device revoked later, dated before', before.wire],
    ['by a device revoked earlier', after.wire],
    ['by someone outside the conversation', stranger.wire],
    ['of another room', elsewhere.wire],
    [
      "a member's event by a device that is not theirs",
      resigned(withEv(first.wire, { dev: keyId(mallory.dk.pk) }), mallory.dk.sk),
    ],
    ['changed content', { ...first.wire, c: { body: 'hello?' } }],
    ['content of the wrong shape', buildEvent(vera, room, 'msg', { body: '' }, [], 0, AT).wire],
    ['a changed signature', { ...first.wire, sig: second.wire.sig }],
    ['a signature that is not base64url', { ...first.wire, sig: '*' }],
    ['a first event with a depth', resigned(withEv(first.wire, { depth: 1 }), vera.dk.sk)],
    ['parents at depth 0', resigned(withEv(second.wire, { depth: 0 }), bob.dk.sk)],
    ['a parent twice', resigned(withEv(second.wire, { prev: [first.id, first.id] }), bob.dk.sk)],
    ['a parent that is no id', resigned(withEv(second.wire, { prev: ['x'] }), bob.dk.sk)],
    ['11 parents', resigned(withEv(second.wire, { prev: many }), bob.dk.sk)],
    ['a depth past its limit', resigned(withEv(second.wire, { depth: 2 ** 40 }), bob.dk.sk)],
    ['a negative time', resigned(withEv(first.wire, { ts: -1 }), vera.dk.sk)],
    ['a float in the core', withEv(first.wire, { ts: AT + 0.5 })],
    [
      'content over its size limit',
      buildEvent(vera, room, 'sticker' as never, { pad: 'x'.repeat(17_000) } as Content, [], 0, AT)
        .wire,
    ],
    [
      'a core over its size limit',
      resigned(withEv(first.wire, { pad: 'x'.repeat(2100) }), vera.dk.sk),
    ],
    ['without its content field', { ev: first.wire.ev, sig: first.wire.sig }],
    ['not an object', 'event'],
    ['content that is an array', { ...first.wire, c: [] }],
  ]

  const checked = (raw: unknown, a: RoomAuth) => {
    const r = validate(raw, a)
    return r.ok
      ? { ok: true, id: r.id, revoked: r.revoked }
      : { ok: false, why: r.why, refused: refusedFor(r.why, claimedId(raw)) }
  }

  const wires = [first, second, edit, react, redact, call, merge, newer]
  return {
    tags: { event: TAG_EVENT, sig: TAG_SIG },
    room,
    members: [V, B],
    devices: certs,
    built: wires.map(({ id: eid, wire }) => ({
      id: eid,
      wire,
      id_input: hex(concat(utf8(TAG_EVENT), utf8(JSON.stringify(sortedCore(wire.ev))))),
      target: targetOf(wire),
    })),
    // `open`: the same check in a room that takes any sender (no member list).
    cases: cases.map(([name, raw]) => ({
      name,
      raw,
      claimed: claimedId(raw),
      newer: isRecord(raw) && newerEvent(raw.ev),
      result: checked(raw, auth),
      open: checked(raw, { ...auth, members: null }),
    })),
    // Whether an event may act on its target, for every pair of the events above.
    targets: wires.flatMap(a =>
      wires.map(t => ({ ev: a.id, target: t.id, ok: authorizeTarget(a.wire.ev, t.wire) }))
    ),
    forwarded_edit: authorizeTarget(edit.wire.ev, {
      ...first.wire,
      c: { body: '', fwd: { name: 'x', ts: 0, body: 'y' } },
    }),
    order: [
      [AT, AT, []],
      [AT + 10 * 60_000, AT, []],
      [AT - 5, AT, [AT + 3, AT + 1]],
      [0, AT, []],
      [AT, AT + 60_001, []],
    ].map(([ts, got, prev]) => {
      const eff = effTsOf(ts as number, got as number, prev as number[])
      return {
        ts,
        received: got,
        prev,
        eff,
        sort: sortKeyOf(eff, 3, first.id),
        late: isLate(eff, got as number),
      }
    }),
  }
}

// The core's keys in canonical order (every value here is canonical as JSON writes it).
const sortedCore = (core: object) =>
  Object.fromEntries(Object.entries(core).sort(([a], [b]) => (a < b ? -1 : 1)))

interface Posted {
  name: string
  id: string
  wire: WireV2
  out: string
}

const world = (rules: number) => {
  const w = fixedWorld('owner', rules, { coOwners: ['partner'] })
  const posted: Posted[] = [{ name: 'the genesis', id: w.srv, wire: w.wires.get(w.srv)!, out: 'A' }]
  const note = (
    name: string,
    s: { id: string; wire: WireV2; out: { s: string; why?: string } }
  ) => {
    posted.push({
      name,
      id: s.id,
      wire: s.wire,
      out: s.out.why ? `${s.out.s}:${s.out.why}` : s.out.s,
    })
    return s
  }
  const O = w.who('owner')
  const M = w.who('member')
  note('a channel', w.post('owner', 'channel', { id: CH, name: 'general', kind: 'text', pos: 0 }))
  note('an invite', w.post('owner', 'add', { to: M.a }))
  note(
    'a join that introduces its device',
    w.post('member', 'join', p => ({
      idb: { ik: M.a, dcert: signDeviceCert2(M.ik, w.srv, M.a, M.dev, p.iprev) },
    }))
  )
  const msg = note('a message', w.post('member', 'msg', { body: 'hello', ch: CH }))
  note('a reply', w.post('owner', 'msg', { body: 'hi', ch: CH, reply: msg.id }))
  note('an edit', w.post('member', 'edit', { target: msg.id, body: 'hello!', ch: CH }))
  note(
    'an edit that names no channel',
    w.post('member', 'edit', { target: msg.id, body: 'hello?' })
  )
  note(
    'a reaction',
    w.post('owner', 'react', { target: msg.id, key: '\u{1f44d}', on: true, ch: CH })
  )
  note('a pin', w.post('owner', 'pin', { target: msg.id, on: true, ch: CH }))
  note(
    'a message with a field this version does not know',
    w.post('member', 'msg', { body: 'x', ch: CH, flair: { n: 1 } })
  )
  note('a deleted message', w.post('member', 'redact', { target: msg.id, ch: CH }))
  note(
    'a content kind this version does not know',
    w.post('member', 'sticker', { ch: CH, pack: 'x' })
  )
  note('an access kind this version does not know', w.post('owner', 'ritual', { x: 1 }))
  const phone = w.device('member', 'member 2')
  note(
    'a second device',
    w.post('member 2', 'device_add', p => ({
      dcert: signDeviceCert2(M.ik, w.srv, M.a, phone.dev, p.iprev),
    }))
  )
  note(
    'a message from the second device',
    w.post('member 2', 'msg', { body: 'from my phone', ch: CH })
  )
  if (rules >= 6) note('a seal', w.post('member 2', SEAL, {}))
  const seen = (p: { seen?: Record<string, number> }) => p.seen?.[phone.dev] ?? -1
  note(
    'a device revoked by its identity',
    w.post('member', 'device_revoke', p => ownRevocation(M.ik, w.srv, phone.dev, seen(p), rules), {
      to: phone.dev,
    })
  )
  note(
    'a rotation',
    w.post('member', 'primary_rotate', p =>
      ownRotation(M.ik, w.srv, M.dev, p.iprev, { pcert: M.a, keep: [], seen: p.seen ?? {} }, rules)
    )
  )
  const x = w.build('member', 'mark', {})
  const y = w.build('member', 'mark', {}, { ts: w.now + 5 })
  note('a mark', { ...x, out: w.receive(x.id, x.wire) })
  note(
    'a proof of two events at one position',
    w.post('owner', 'proof', { x: headerOf(x.wire), y: headerOf(y.wire) })
  )
  const g = { note: 'the new server' }
  const P = w.who('partner')
  note(
    'an upgrade its other owner countersigned',
    w.post('owner', 'upgrade', { g, sigs: { [P.a]: signUpgrade(P.ik, w.srv, g, rules) } })
  )
  return { w, posted, O, M, P, phone, x, y, g }
}

const result2 = (raw: unknown, srv: string | null, rules?: number) => {
  const r = validate2(raw, srv, rules)
  const u = unsigned2(raw, srv, rules)
  return {
    ...(r.ok
      ? { ok: true, id: r.id, isig: r.wire.isig !== undefined }
      : { ok: false, why: r.why, refused: refusedFor(r.why, claimedId2(raw)) }),
    unsigned: u.ok ? true : u.why,
  }
}

const mutations = (w: FixedWorld, posted: Posted[], who: { O: Who; M: Who }, rules: number) => {
  const by = (name: string) => posted.find(p => p.name === name)!.wire
  const msg = by('a message')
  const chan = by('a channel')
  const genesis = by('the genesis')
  const join = by('a join that introduces its device')
  const m = who.M.dk.sk
  const o = who.O.dk.sk
  const list: [string, unknown, string | null][] = [
    ['an unknown field beside the event', { ...msg, hint: 1 }, w.srv],
    ['an unknown signed field in the core', resigned2(withEv(msg, { flags: 1 }), m), w.srv],
    ['an unknown unsigned field in the core', withEv(msg, { flags: 1 }), w.srv],
    ['a content field added after signing', { ...msg, c: { ...msg.c, flair: 1 } }, w.srv],
    ['a newer format', resigned2(withEv(msg, { v: 3 }), m), w.srv],
    ['a layer this version does not know', resigned2(withEv(msg, { L: 'z' }), m), w.srv],
    ['a layer that is no text', withEv(msg, { L: 7 }), w.srv],
    ['of another server', msg, digestOf('another server')],
    ['checked as a genesis', msg, null],
    ['a genesis checked inside a server', genesis, w.srv],
    ['a genesis with a server id', resigned2(withEv(genesis, { srv: w.srv }), o), null],
    ['a genesis with a seq', resigned2(withEv(genesis, { seq: 1 }), o), null],
    ['a genesis in the content layer', resigned2(withEv(genesis, { L: 'c' }), o), null],
    ['a changed signature', { ...msg, sig: chan.sig }, w.srv],
    ["signed by another member's device", resigned2(msg, o), w.srv],
    ['changed content', { ...msg, c: { ...msg.c, body: 'bye' } }, w.srv],
    ['a message without content', { ...msg, c: null }, w.srv],
    ['an access event without content', { ...chan, c: null }, w.srv],
    ['content that is an array', { ...msg, c: [] }, w.srv],
    ['no access parents', resigned2(withEv(msg, { ap: [] }), m), w.srv],
    ['an access parent twice', resigned2(withEv(msg, { ap: [w.srv, w.srv] }), m), w.srv],
    ['content parents on an access event', resigned2(withEv(chan, { prev: [] }), o), w.srv],
    ['a previous access event on a message', resigned2(withEv(msg, { aprev: w.srv }), m), w.srv],
    ['a previous message on an access event', resigned2(withEv(chan, { cprev: w.srv }), o), w.srv],
    [
      '11 content parents',
      resigned2(withEv(msg, { prev: Array.from({ length: 11 }, (_, i) => digestOf(`p${i}`)) }), m),
      w.srv,
    ],
    ['a key digest on a message', resigned2(withEv(msg, { ikd: digestOf('ikd') }), m), w.srv],
    ['a core over its size limit', resigned2(withEv(msg, { pad: 'x'.repeat(2100) }), m), w.srv],
    ['a float seq', withEv(msg, { seq: 1.5 }), w.srv],
    ['without its signature field', { ev: msg.ev, c: msg.c }, w.srv],
    ['not an object', null, w.srv],
    ['a join whose content lost its certificate', { ...join, c: {} }, w.srv],
  ]
  if (rules >= 6) {
    const { isig: _i, ikh: _k, ...bare } = chan
    const partner = key('ik partner')
    list.push(
      ['a control event without its identity signature', bare, w.srv],
      ['a control event with only its key', { ...bare, ikh: chan.ikh }, w.srv],
      [
        "a control event under another identity's key",
        { ...chan, ikh: by('a join that introduces its device').ikh },
        w.srv,
      ],
      [
        "a control event signed by another identity's key",
        { ...chan, isig: by('a join that introduces its device').isig },
        w.srv,
      ],
      [
        'a message that carries an identity signature',
        { ...msg, isig: chan.isig, ikh: chan.ikh },
        w.srv,
      ],
      ['a control event whose core names no key digest', resigned2(noDigest(chan), o), w.srv],
      ['a cut identity signature', { ...chan, isig: chan.isig!.slice(0, -4) }, w.srv],
      [
        "an identity signature by another owner's key",
        {
          ...chan,
          isig: b64u(hybridSign(partner.sk, concat(utf8(TAG_SIG2), eventIdBytes2(chan.ev)))),
        },
        w.srv,
      ]
    )
  }
  return list.map(([name, raw, srv]) => ({
    name,
    raw: JSON.parse(JSON.stringify(raw ?? null)) as unknown,
    srv,
    claimed: claimedId2(raw),
    newer: isRecord(raw) && newerEvent(raw.ev),
    room: result2(raw, srv, rules),
    unknown: result2(raw, srv),
  }))
}

const v2 = (rules: number) => {
  const { w, posted, O, M, P, phone, x, y, g } = world(rules)
  const srv = w.srv
  const revoke = { ik: M.a, dk: phone.dev, seen: 7 }
  const up = signUpgrade(P.ik, srv, g, rules)
  return {
    rules,
    srv,
    people: Object.fromEntries([...w.people].map(([name, p]) => [name, { ik: p.a, dk: p.dev }])),
    // Every event of the server in the order it was received, with what the room made of it:
    // A admitted, C stored content, R refused, M malformed.
    events: posted.map(p => ({
      name: p.name,
      id: p.id,
      wire: p.wire,
      out: p.out,
      id_input: hex(concat(utf8(TAG_EVENT2), utf8(JSON.stringify(sortedCore(p.wire.ev))))),
      identity_signed: identitySigned(rules, p.wire.ev.L, p.wire.ev.t),
      room: result2(p.wire, p.wire.ev.t === 'genesis' ? null : srv, rules),
      unknown: result2(p.wire, p.wire.ev.t === 'genesis' ? null : srv),
      jobs: sigJobs(p.id, p.wire).map(j => ({
        kind: j.kind,
        key: b64u(j.key),
        msg: b64u(j.msg),
        sig: b64u(j.sig),
      })),
      header: p.wire.ev.t === 'genesis' ? null : headerOk(p.id, headerOf(p.wire), srv, rules),
      header_unknown: p.wire.ev.t === 'genesis' ? null : headerOk(p.id, headerOf(p.wire), srv),
      read: p.wire.ev.L === 'a' ? aclEvOf(p.id, p.wire) : contentEvOf(p.id, p.wire),
    })),
    refused: mutations(w, posted, { O, M }, rules),
    equivocation: { x: headerOf(x.wire), y: headerOf(y.wire) },
    records: {
      revoke_input: hex(revokeInput(srv, revoke)),
      revoke_sig: signRevocation2(M.ik, srv, phone.dev, 7),
      revoke_relayed: rules >= 6 ? signRevocation6(M.ik, srv, phone.dev, 7) : null,
      rotate_sig: signRotation2(M.ik, srv, M.dev, undefined, { pcert: M.a, keep: [phone.dev] }),
      rotate_sig_at: signRotation2(M.ik, srv, M.dev, srv, {
        pcert: M.a,
        keep: [],
        seen: { [phone.dev]: 3 },
      }),
      upgrade_input: hex(upgradeInput(srv, g)),
      upgrade: { g, by: P.a, sig: up },
      upgrade_ok: {
        room: upgradeSigOk(P.a, srv, g, up, rules),
        unknown: upgradeSigOk(P.a, srv, g, up),
        other_rules: upgradeSigOk(P.a, srv, g, up, rules >= 6 ? RULES_NEXT : RULES_VERSION),
        other_owner: upgradeSigOk(O.a, srv, g, up, rules),
        other_genesis: upgradeSigOk(P.a, srv, { note: 'another' }, up, rules),
      },
    },
  }
}

export const eventsVectors = () => ({
  v: 1,
  tags2: {
    event: TAG_EVENT2,
    sig: TAG_SIG2,
    upgrade: TAG_UPGRADE,
    revoke: TAG_REVOKE,
    rotate: TAG_ROTATE,
  },
  v1: v1(),
  v2: [RULES_TEXT_ONLY, RULES_NEXT, RULES_VERSION].map(v2),
  refusals: [
    'shape',
    'size',
    'room',
    'sender',
    'device',
    'revoked',
    'signature',
    'content',
    'prev',
    'depth',
    'auth',
    'newer',
    'server',
    'later',
  ].map(why => ({ why, refused: refusedFor(why, id('x')) })),
  newer: [
    { v: 1 },
    { v: 2, L: 'a' },
    { v: 2, L: 'c' },
    { v: 2, L: 'x' },
    { v: 2, L: 3 },
    { v: 2 },
    { v: 3 },
    { v: 3, L: 'x' },
    { v: 2.5 },
    { v: '3' },
    { v: 1, L: 'x' },
    {},
    null,
    [],
    'v3',
  ].map(ev => ({ ev, newer: !!newerEvent(ev) })),
})
