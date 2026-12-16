// The handshake of p2p/handshake.ts with fixed randomness: every message of both versions, the
// keys each side derives, and what each side refuses.
import { b64u, canonicalBytes, fromB64u, parseCanonicalBytes } from '../../app/lib/p2p/canonical'
import {
  Initiator,
  Responder,
  VERSIONS,
  type Established,
  type Me,
  type Purpose,
  type Version,
} from '../../app/lib/p2p/handshake'
import { peerId, signCert, withSuffix } from '../../app/lib/p2p/keys'
import { AT, device, FixedRandom, key } from './fixed'

export const meOf = (who: string, n = 1, hybrid = true, suffix = 0): Me => {
  const d = device(who, n)
  return {
    dk: d.dk,
    cert: d.cert,
    peer: withSuffix(peerId(d.dk.pk), suffix),
    hybrid: hybrid ? d.hybrid : null,
  }
}

const sideOf = (me: Me) => ({
  dk: b64u(me.dk.sk),
  cert: me.cert,
  peer: me.peer,
  hybrid: me.hybrid ? { up: b64u(me.hybrid.up), hcert: me.hybrid.hcert } : null,
})

const keysOf = (e: Established) => ({
  version: e.version,
  remote: { ik: e.remote.ik, dk: e.remote.dk, hk: e.remote.hk },
  send: b64u(e.keys.send),
  recv: b64u(e.keys.recv),
  bulk_send: b64u(e.keys.bulkSend),
  bulk_recv: b64u(e.keys.bulkRecv),
})

type Change = (bytes: Uint8Array) => Uint8Array

interface Opts {
  name: string
  i: Me
  r: Me
  purpose?: Purpose
  // What the initiator offers and what the responder takes.
  offer?: Version
  takes?: readonly Version[]
  // The purpose the responder expects, when not the initiator's.
  expects?: Purpose
  // The peer id the initiator dialed and the one the responder saw, when not the real ones.
  dialed?: string
  from?: string
  // A change to a message on its way; `agreed`: the sender's transcript holds the changed bytes
  // too (a field a newer version sends).
  h1?: Change
  h1Agreed?: boolean
  h2?: Change
  h3?: Change
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e))

// One run. Random bytes are drawn by the initiator when it is made (its nonce, then the seed of
// its ephemeral key) and by the responder when it is made (its nonce) and when it reads the
// first message (64 bytes for its encapsulation).
const run = async (o: Opts) => {
  const purpose = o.purpose ?? 'peer'
  const rng = new FixedRandom(`handshake ${o.name}`)
  const out: Record<string, unknown> = {
    name: o.name,
    purpose,
    offer: o.offer ?? 2,
    takes: o.takes ?? VERSIONS,
    expects: o.expects ?? purpose,
    initiator: sideOf(o.i),
    responder: sideOf(o.r),
    dialed: o.dialed ?? o.r.peer,
    from: o.from ?? o.i.peer,
    random: rng.label,
  }
  await rng.use(async () => {
    const init = new Initiator(o.i, o.dialed ?? o.r.peer, purpose, o.offer ?? 2)
    out.draws_initiator = rng.taken()
    const resp = new Responder(o.r, o.from ?? o.i.peer, o.expects ?? purpose, o.takes ?? VERSIONS)
    const made = rng.taken()
    let h1 = init.h1()
    out.version = init.version
    if (o.h1) {
      h1 = o.h1(h1)
      if (o.h1Agreed) (init as unknown as { h1Bytes: Uint8Array }).h1Bytes = h1
    }
    out.h1 = b64u(h1)
    let h2: Uint8Array
    try {
      h2 = await resp.h1(h1)
    } catch (e) {
      out.draws_responder = [...made, ...rng.taken()]
      out.refused = { by: 'responder', at: 'h1', error: errorText(e) }
      return
    }
    out.draws_responder = [...made, ...rng.taken()]
    if (o.h2) h2 = o.h2(h2)
    out.h2 = b64u(h2)
    let est: Established & { h3: Uint8Array }
    try {
      est = await init.h2(h2)
    } catch (e) {
      out.refused = { by: 'initiator', at: 'h2', error: errorText(e) }
      return
    }
    out.initiator_keys = keysOf(est)
    const h3 = o.h3 ? o.h3(est.h3) : est.h3
    out.h3 = b64u(h3)
    try {
      out.responder_keys = keysOf(await resp.h3(h3))
    } catch (e) {
      out.refused = { by: 'responder', at: 'h3', error: errorText(e) }
    }
  })
  return out
}

const edit =
  (change: (v: Record<string, unknown>) => Record<string, unknown>): Change =>
  bytes =>
    canonicalBytes(change(parseCanonicalBytes(bytes) as Record<string, unknown>))

const flipBox: Change = edit(v => {
  const box = fromB64u(v.box as string)
  box[box.length - 1] ^= 1
  return { ...v, box: b64u(box) }
})

export const handshakeVectors = async () => {
  const vera = meOf('vera')
  const bob = meOf('bob')
  const veraOld = meOf('vera', 1, false)
  const bobOld = meOf('bob', 1, false)
  const mallory = meOf('mallory')
  const stolen: Me = {
    ...vera,
    cert: signCert(key('ik mallory'), vera.dk.pk, AT, 'Stolen'),
    hybrid: null,
  }
  const cases: Opts[] = [
    { name: 'version 2', i: vera, r: bob },
    { name: 'version 1', i: vera, r: bob, offer: 1 },
    { name: 'version 1, both without hybrid keys', i: veraOld, r: bobOld },
    { name: 'an initiator without hybrid keys offers version 1', i: veraOld, r: bob },
    { name: 'a rekey, version 2', i: vera, r: bob, purpose: 'rekey', takes: [2] },
    { name: 'a rekey, version 1', i: vera, r: bob, purpose: 'rekey', offer: 1, takes: [1] },
    { name: 'a suffixed responder id', i: vera, r: meOf('bob', 1, true, 2) },
    { name: 'a suffixed initiator id', i: meOf('vera', 1, true, 3), r: bob },
    {
      name: 'a first message with a field this version does not know',
      i: vera,
      r: bob,
      h1: edit(v => ({ ...v, later: { x: [1, 2] } })),
      h1Agreed: true,
    },
    { name: 'version 2 to a responder without hybrid keys', i: vera, r: bobOld },
    { name: 'a version the responder does not take', i: vera, r: bob, offer: 1, takes: [2] },
    {
      name: 'a version this build does not know',
      i: vera,
      r: bob,
      h1: edit(v => ({ ...v, v: 3 })),
    },
    {
      name: 'a rekey offered to a new session',
      i: vera,
      r: bob,
      purpose: 'rekey',
      expects: 'peer',
    },
    {
      name: 'a first message that is not canonical',
      i: vera,
      r: bob,
      h1: b => Uint8Array.from([...b, 0x20]),
    },
    {
      name: 'a first message without its nonce',
      i: vera,
      r: bob,
      h1: edit(({ n: _n, ...v }) => v),
    },
    {
      name: 'a short ephemeral key',
      i: vera,
      r: bob,
      h1: edit(v => ({ ...v, e: (v.e as string).slice(0, -4) })),
    },
    {
      name: 'a version 1 key of small order',
      i: vera,
      r: bob,
      offer: 1,
      h1: edit(v => ({ ...v, e: b64u(new Uint8Array(32)) })),
    },
    {
      name: 'a first message changed on its way',
      i: vera,
      r: bob,
      h1: edit(v => ({ ...v, n: b64u(new Uint8Array(16)) })),
    },
    { name: 'a second message whose box was changed', i: vera, r: bob, h2: flipBox },
    {
      name: 'a second message without its box',
      i: vera,
      r: bob,
      h2: edit(({ box: _b, ...v }) => v),
    },
    {
      name: 'a second message that gained a field on its way',
      i: vera,
      r: bob,
      h2: edit(v => ({ ...v, later: 1 })),
    },
    { name: 'a responder that is not the device dialed', i: vera, r: bob, dialed: mallory.peer },
    { name: 'a responder that saw another peer id', i: vera, r: bob, from: mallory.peer },
    { name: 'a third message whose box was changed', i: vera, r: bob, h3: flipBox },
    {
      name: 'a third message from the responder itself',
      i: vera,
      r: bob,
      h3: () => canonicalBytes({ box: '' }),
    },
    {
      name: 'a device key another identity certified is a device of that identity',
      i: stolen,
      r: bob,
    },
    {
      name: 'a message past the largest handshake',
      i: vera,
      r: bob,
      h1: edit(v => ({ ...v, pad: 'x'.repeat(48 * 1024) })),
    },
  ]
  const out = []
  for (const c of cases) out.push(await run(c))
  return { v: 1, cases: out }
}
