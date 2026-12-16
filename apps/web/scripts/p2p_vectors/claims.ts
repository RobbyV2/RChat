// What a contact holds about an identity (p2p/contact_claims.ts): messages from a fixed pool
// arrive in seeded orders from every kind of source, the user accepts, verifies and undoes, and
// every step lists what the contact then shows and the digest of what it stores.
import { sha256 } from '../../app/lib/crypto/hash'
import { b64u, canonicalBytes } from '../../app/lib/p2p/canonical'
import {
  chainKey,
  headOf,
  makeCreation,
  makeRecovery,
  makeRemoval,
  makeReset,
  recordId,
  signCertV2,
  signProfileV2,
  signRevocationV2,
  signSuccessionV1,
  signSuccessionV2,
} from '../../app/lib/p2p/chain'
import {
  CLAIMS_MAX,
  ContactClaims,
  HELD_MS,
  HELD_RECORDS,
  MANY_MOVES,
  MANY_RECORDS,
  rankRestore,
  SCAN,
  serverSuccClaims,
  tokenOk,
  warningText,
  type BadgeToken,
  type ClaimLimits,
  type ClaimMsg,
  type ClaimRef,
  type Src,
} from '../../app/lib/p2p/contact_claims'
import { signCert, signProfile, signRevocation, signSuccession } from '../../app/lib/p2p/keys'
import { LOCAL } from '../../app/lib/p2p/limits'
import { AT, id, key, plain } from './fixed'

const SOURCES: Src[] = ['card', 'hello', 'qr', 'safety', 'server', 'carried']

// mulberry32
const prng = (seed: number) => () => {
  seed |= 0
  seed = (seed + 0x6d2b79f5) | 0
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296
}

const SMALL: ClaimLimits = {
  certs2Kept: 2,
  revs2Kept: 2,
  profiles2Kept: 2,
  badgesHeld: 2,
  storedRecords: 6,
  storedV1: 3,
}

const pool = () => {
  const ik = key('ik vera')
  const I = id('ik vera')
  const rk = key('rk vera')
  const rk2 = key('rk2 vera')
  const thief = key('rk thief')
  const p0 = key('pk0 vera')
  const p1 = key('pk1 vera')
  const ck = (name: string) => chainKey(key(name))
  const cr = makeCreation(ik, rk, chainKey(p0), AT)
  const crThief = makeCreation(ik, thief, ck('pk0 thief'), AT + 1)
  const crOther = makeCreation(key('ik mallory'), key('rk mallory'), ck('pk0 mallory'), AT)
  const h0 = headOf(cr)
  const r1 = makeRecovery(I, rk, h0, chainKey(p1), [id('dk vera 2')], AT + 10)
  const reset2 = makeReset(I, rk, rk2, headOf(r1), ck('pk2 vera'), [id('dk vera 2')], AT + 20)
  const sibling = makeRecovery(I, rk, h0, ck('pk1b vera'), [id('dk vera 3')], AT + 11)
  const removal = makeRemoval(I, rk, h0, ck('pkx vera'), [id('dk vera 2')], AT + 12)
  const rival = makeReset(I, rk, thief, h0, ck('pkz vera'), [id('dk thief')], AT + 13)
  const forged = {
    ...r1,
    sig: makeRecovery(I, thief, h0, chainKey(p1), [id('dk vera 2')], AT + 10).sig,
  }
  const onThief = makeRecovery(
    I,
    thief,
    headOf(crThief),
    ck('pk1 thief'),
    [id('dk thief')],
    AT + 14
  )
  const next = key('ik vera next')
  const nrk = key('rk vera next')
  const ncr = makeCreation(next, nrk, ck('pk0 vera next'), AT + 30)
  const next2 = key('ik vera other')
  const ncr2 = makeCreation(next2, key('rk vera other'), ck('pk0 vera other'), AT + 31)
  const token = (iat: number, head?: { n: number; d: string }, of = I): BadgeToken => ({
    sub: 'vera@chat.example.org',
    ik: of,
    ...(head ? { head } : {}),
    iat,
  })
  const msgs: Record<string, ClaimMsg> = {
    cr: { k: 'cr', cr },
    'cr by a thief of the identity key': { k: 'cr', cr: crThief },
    'cr of another identity': { k: 'cr', cr: crOther },
    'cr with a field added': { k: 'cr', cr: { ...cr, note: 1 } },
    'rec 1': { k: 'rec', rec: r1 },
    'rec 2, a reset': { k: 'rec', rec: reset2 },
    'rec 1, a sibling': { k: 'rec', rec: sibling },
    'rec 1, a removal': { k: 'rec', rec: removal },
    'rec 1, a rival reset': { k: 'rec', rec: rival },
    'rec 1 with a signature by another key': { k: 'rec', rec: forged },
    "rec on the thief's record": { k: 'rec', rec: onThief },
    'cert1 device 1': { k: 'cert1', cert: signCert(ik, key('dk vera 1').pk, AT, 'Browser') },
    'cert1 device 2': { k: 'cert1', cert: signCert(ik, key('dk vera 2').pk, AT + 1, 'Phone') },
    'cert1 by another identity': {
      k: 'cert1',
      cert: signCert(key('ik mallory'), key('dk vera 1').pk, AT, 'x'),
    },
    'rev1 device 1': { k: 'rev1', rev: signRevocation(ik, id('dk vera 1'), AT + 5) },
    profile1: { k: 'profile1', profile: signProfile(ik, 'Vera', AT) },
    'cert2 device 3 under the first primary': {
      k: 'cert2',
      cert: signCertV2(p0, I, 0, id('dk vera 3'), AT + 2, 'Tablet'),
    },
    'cert2 device 4 under the second primary': {
      k: 'cert2',
      cert: signCertV2(p1, I, 1, id('dk vera 4'), AT + 12, 'Laptop'),
    },
    'cert2 device 5 under the second primary': {
      k: 'cert2',
      cert: signCertV2(p1, I, 1, id('dk vera 5'), AT + 13, 'Desk'),
    },
    'cert2 under a key of no chain': {
      k: 'cert2',
      cert: signCertV2(thief, I, 0, id('dk thief'), AT + 2, 'Thief'),
    },
    'rev2 device 3 by the first primary': {
      k: 'rev2',
      rev: signRevocationV2(p0, I, id('pk0 vera'), 0, id('dk vera 3'), AT + 3),
    },
    'rev2 device 2 by the recovery key': {
      k: 'rev2',
      rev: signRevocationV2(rk, I, id('pk1 vera'), 1, id('dk vera 2'), AT + 15),
    },
    'rev2 device 4 by the second primary': {
      k: 'rev2',
      rev: signRevocationV2(p1, I, id('pk1 vera'), 1, id('dk vera 4'), AT + 16),
    },
    'profile2 under the first primary': {
      k: 'profile2',
      profile: signProfileV2(p0, I, 0, 'Vera P', AT + 4),
    },
    'profile2 under the second primary': {
      k: 'profile2',
      profile: signProfileV2(p1, I, 1, 'Vera Q', AT + 14, '#a1b2c3'),
    },
    'profile2 under the second primary, later': {
      k: 'profile2',
      profile: signProfileV2(p1, I, 1, 'Vera R', AT + 17),
    },
    'succ, the first form': { k: 'succ', succ: signSuccession(ik, next, AT + 30) },
    'succ v1 with its creation record': {
      k: 'succ',
      succ: signSuccessionV1(ik, nrk, ncr, AT + 30),
      succ_cr: ncr,
    },
    'succ v1 without its creation record': {
      k: 'succ',
      succ: signSuccessionV1(ik, nrk, ncr, AT + 30),
    },
    'succ v2 at the creation record': {
      k: 'succ',
      succ: signSuccessionV2(rk, I, h0, nrk, ncr, AT + 30),
      succ_cr: ncr,
    },
    'succ v2 at record 1 with the chain': {
      k: 'succ',
      succ: signSuccessionV2(rk, I, headOf(r1), nrk, ncr, AT + 31),
      succ_cr: ncr,
      chain: [r1],
    },
    'succ v2 to another identity at record 2': {
      k: 'succ',
      succ: signSuccessionV2(rk2, I, headOf(reset2), key('rk vera other'), ncr2, AT + 32),
      succ_cr: ncr2,
      chain: [r1, reset2],
    },
    'succ v2 by the replaced recovery key': {
      k: 'succ',
      succ: signSuccessionV2(rk, I, headOf(reset2), key('rk vera other'), ncr2, AT + 33),
      succ_cr: ncr2,
    },
    'badge without a head': { k: 'badge', token: token(100) },
    'badge at the creation record': { k: 'badge', token: token(200, h0) },
    'badge at record 1': { k: 'badge', token: token(300, headOf(r1)) },
    'badge at record 2': { k: 'badge', token: token(400, headOf(reset2)) },
    'badge at an older time': { k: 'badge', token: token(50, headOf(r1)) },
    'badge of another identity': { k: 'badge', token: token(500, h0, id('ik mallory')) },
  }
  const refs: ClaimRef[] = [
    { kind: 'cr', id: recordId(cr) },
    { kind: 'cr', id: recordId(crThief) },
    { kind: 'succ', new: id('ik vera next') },
    { kind: 'succ', new: id('ik vera other') },
  ]
  return {
    I,
    msgs,
    refs,
    cr,
    crThief,
    crOther,
    r1,
    reset2,
    rival,
    rk: id('rk vera'),
    rk2: id('rk2 vera'),
  }
}

const digestOf = (c: ContactClaims) => b64u(sha256(canonicalBytes(plain(c.toJSON()))))

const viewOf = (c: ContactClaims) => {
  const C = c.chain()
  const held = c.held()
  return {
    st: c.st,
    proof: c.proof,
    warning: c.warning,
    warnings: c.warnings('Vera'),
    heads: C ? C.heads : null,
    frozen: C ? C.frozen : null,
    recs: [...c.recs.values()].map(recordId).sort(),
    trusted: c.trusted(),
    name: c.name('card name') ?? null,
    half: c.half(),
    claims: c.claims().map(x =>
      x.kind === 'cr'
        ? { kind: 'cr', id: x.id }
        : {
            kind: 'succ',
            new: x.new,
            v: x.v,
            direct: x.direct,
            legacy: x.legacy ?? false,
            accepted: x.accepted ?? false,
            verified: x.verified ?? false,
            dead: x.dead ?? false,
            head: x.head ?? null,
          }
    ),
    held: {
      succ: held.succ.length,
      recs: held.recs.map(recordId).sort(),
      badges: held.badges.length,
    },
    badge: c.badge ?? null,
    digest: digestOf(c),
  }
}

type Step =
  | { receive: string; src: Src; now: number }
  | { accept: number }
  | { verify: number }
  | { undo: number }
  | { stored: true }

// The messages that prove the identity key is in use, which end a contact's trust in any
// creation record: most traces leave them out so the chain is exercised.
const PROVES = [
  'rev1 device 1',
  'profile1',
  'cert1 device 2',
  'succ, the first form',
  'succ v1 with its creation record',
  'succ v1 without its creation record',
]

const trace = (seed: number) => {
  const { I, msgs, refs } = pool()
  const rnd = prng(seed)
  const pick = <T>(xs: readonly T[]) => xs[Math.floor(rnd() * xs.length)]
  const mode = seed % 3
  const names = Object.keys(msgs).filter(n => mode === 2 || !PROVES.includes(n))
  const lim = seed % 4 === 0 ? SMALL : LOCAL.contacts
  let now = AT + 1000
  const src: Src =
    mode === 0
      ? pick(['card', 'hello', 'qr', 'safety'] as const)
      : mode === 1
        ? pick(['server', 'carried', 'card'] as const)
        : pick(SOURCES)
  const first =
    mode === 0
      ? ['cr', 'cert1 device 1']
      : mode === 1
        ? ['cert1 device 1']
        : Array.from({ length: Math.floor(rnd() * 4) }, () => pick(names))
  let c = new ContactClaims(
    I,
    src,
    first.map(n => msgs[n]),
    now,
    lim
  )
  const steps: { step: Step; did: boolean | null; view: ReturnType<typeof viewOf> }[] = []
  const count = 10 + Math.floor(rnd() * 14)
  for (let i = 0; i < count; i += 1) {
    const roll = rnd()
    let step: Step
    let did: boolean | null = null
    if (roll < 0.78) {
      now += rnd() < 0.08 ? HELD_MS : Math.floor(rnd() * 5000)
      step = { receive: pick(names), src: pick(SOURCES), now }
      c.receive(msgs[step.receive], step.src, now)
    } else if (roll < 0.85) {
      step = { accept: Math.floor(rnd() * refs.length) }
      did = c.accept(refs[step.accept])
    } else if (roll < 0.91) {
      step = { verify: Math.floor(rnd() * refs.length) }
      did = c.verify(refs[step.verify])
    } else if (roll < 0.95) {
      step = { undo: Math.floor(rnd() * refs.length) }
      did = c.undo(refs[step.undo])
    } else {
      step = { stored: true }
      const read = ContactClaims.parse(plain(c.toJSON()), lim)
      did = read !== null
      if (read) c = read
    }
    steps.push({ step, did, view: viewOf(c) })
  }
  const stored = plain(c.toJSON())
  const read = ContactClaims.parse(stored, lim)
  return {
    seed,
    small_limits: lim === SMALL,
    src,
    first,
    start: viewOf(
      new ContactClaims(
        I,
        src,
        first.map(n => msgs[n]),
        AT + 1000,
        lim
      )
    ),
    steps,
    // What it stores at the end, for the traces short enough to keep whole, and the digest of
    // what reading that back stores.
    stored: seed <= 6 && JSON.stringify(stored).length < 100_000 ? stored : null,
    reread: read ? digestOf(read) : null,
  }
}

export const claimsVectors = () => {
  const p = pool()
  const { msgs, refs, cr, crThief, crOther, r1, reset2, rival } = p
  const view = (chain: unknown[]) => {
    const c = new ContactClaims(p.I, 'card', [{ k: 'cr', cr }])
    for (const rec of chain) c.receive({ k: 'rec', rec }, 'hello')
    return c.chain()
  }
  const tokens = Object.entries(msgs).flatMap(([name, m]) =>
    m.k === 'badge' ? [[name, m.token] as const] : []
  )
  return {
    v: 1,
    ik: p.I,
    limits: {
      default: LOCAL.contacts,
      small: SMALL,
      claims_max: CLAIMS_MAX,
      held_ms: HELD_MS,
      held_records: HELD_RECORDS,
    },
    texts: {
      many_records: MANY_RECORDS,
      many_moves: MANY_MOVES,
      scan: SCAN,
      warnings: (['impersonation', 'ik-hot', 'phrase', 'move-dead'] as const).map(code => ({
        code,
        text: warningText(code, 'Vera'),
      })),
    },
    // Every message a trace names.
    pool: msgs,
    refs,
    traces: Array.from({ length: 90 }, (_, i) => trace(i + 1)),
    // A badge token against no chain, the creation record alone, and the chain of two records.
    tokens: tokens.map(([name, token]) => ({
      name,
      none: tokenOk(token, undefined),
      at_creation: tokenOk(token, view([])),
      at_record_2: tokenOk(token, view([r1, reset2])),
    })),
    server_moves: [
      [],
      [
        { succ: { new: 'b', verified: true } },
        { succ: { new: 'a', verified: true } },
        { succ: { new: 'b', verified: true } },
        { succ: { new: 'c', verified: false } },
        {},
      ],
    ].map(writes => ({ writes, moves: serverSuccClaims(writes) })),
    // Restoring from a phrase: the recovery key, the ids tried, what was fetched, the outcome.
    restore: (
      [
        ['the creation record only', p.rk, [p.I], [cr], []],
        ['a recovery', p.rk, [p.I], [cr], [r1]],
        ['after a reset, the old phrase', p.rk, [p.I], [cr], [r1, reset2]],
        ['after a reset, the new phrase', p.rk2, [p.I], [cr], [r1, reset2]],
        ['rival resets', p.rk, [p.I], [cr], [r1, rival, makeResetAfter(p)]],
        ['no ids', p.rk, ['', ''], [cr], []],
        ['nothing fetched', p.rk, [p.I], [], []],
        ["another identity's record", p.rk, [p.I], [crOther], []],
        ['two ids, one with a record', p.rk, [id('ik mallory'), p.I, p.I], [cr, crOther], [r1]],
        ["the thief's phrase", id('rk thief'), [p.I], [cr, crThief], [r1]],
        ['records that are none', p.rk, [p.I], [cr, { x: 1 }], [{ y: 2 }, r1]],
      ] as [string, string, string[], unknown[], unknown[]][]
    ).map(([name, rk, ids, crs, recs]) => {
      const out = rankRestore(rk, ids, { crs, recs })
      return {
        name,
        rk,
        ids,
        crs: crs.map(c =>
          c === cr
            ? 'cr'
            : c === crThief
              ? 'cr by a thief of the identity key'
              : c === crOther
                ? 'cr of another identity'
                : c
        ),
        recs: recs.map(r =>
          r === r1
            ? 'rec 1'
            : r === reset2
              ? 'rec 2, a reset'
              : r === rival
                ? 'rec 1, a rival reset'
                : r
        ),
        out:
          out.kind === 'record'
            ? { kind: out.kind, ik: out.ik, head: out.head, chain: out.chain.map(recordId) }
            : out,
      }
    }),
  }
}

// A second reset beside the rival one, so the chain is frozen.
const makeResetAfter = (p: ReturnType<typeof pool>) =>
  makeReset(
    p.I,
    key('rk vera'),
    key('rk2 vera'),
    headOf(p.cr),
    chainKey(key('pk1r vera')),
    [],
    AT + 13
  )
