// Keys, signatures and the identity records of p2p/keys.ts and p2p/chain.ts, with fixed keys.
import { ed25519, ED25519_TORSION_SUBGROUP } from '@noble/curves/ed25519.js'
import { bytesToNumberLE, numberToBytesLE } from '@noble/curves/utils.js'
import { sha512 } from '@noble/hashes/sha2.js'
import { b64u, canonical, concat, fromB64u, utf8 } from '../../app/lib/p2p/canonical'
import {
  chainKey,
  headOf,
  isRevocationV2,
  isSuccessionV1,
  isSuccessionV2,
  makeCreation,
  makeRecovery,
  readSuccession,
  safetyHalf,
  safetyKey,
  signCertV2,
  signProfileV2,
  signRevocationV2,
  signSuccessionV1,
  signSuccessionV2,
  succession2SignedBy,
  TAG2,
  verifyCertV2,
  verifyProfileV2,
  verifyRevocationV2,
  verifySuccessionV1,
  verifySuccessionV2,
  verifySuccessionV2New,
} from '../../app/lib/p2p/chain'
import {
  base32,
  baseId,
  bindingMessage,
  bindingProof,
  cleanName,
  fingerprint,
  hybridKeyOf,
  hybridPublicOf,
  hybridSign,
  hybridSignTagged,
  hybridText,
  isHybridSig,
  isKeyId,
  joinToken,
  keyDigest,
  keyId,
  liveCerts,
  peerId,
  peerIds,
  pinDigest,
  runSigJob,
  sign,
  signCert,
  signHcert,
  signProfile,
  signRevocation,
  signSuccession,
  signTagged,
  TAG,
  UPGRADE_CONTEXT,
  upgradeStatement,
  verify,
  verifyCert,
  verifyHybrid,
  verifyHybridSig,
  verifyHybridTagged,
  verifyProfile,
  verifyRevocation,
  verifySuccession,
  verifyTagged,
  verifyTaggedStrict,
  withSuffix,
} from '../../app/lib/p2p/keys'
import { classical, verify as strict } from '../../app/lib/crypto/sig'
import { SUITE } from '../../app/lib/crypto/suite'
import { AT, bytesOfName, hex, id, key } from './fixed'

const { Point } = ed25519
const T8 = Point.fromHex(ED25519_TORSION_SUBGROUP[1])
const scalarOf = (...parts: Uint8Array[]) =>
  Point.Fn.create(bytesToNumberLE(sha512(concat(...parts))))

// An Ed25519 signature of `msg` by seed `sk` whose R carries a point of order 8: the cofactored
// check takes it, the strict one refuses it.
const torsioned = (sk: Uint8Array, msg: Uint8Array) => {
  const { scalar: a, prefix, pointBytes } = ed25519.utils.getExtendedPublicKey(sk)
  const r = scalarOf(prefix, msg)
  const R = Point.BASE.multiply(r).add(T8).toBytes()
  const k = scalarOf(R, pointBytes, msg)
  return concat(R, numberToBytesLE((r + k * a) % Point.Fn.ORDER, 32))
}

// A signature whose s is the honest one plus the group order: not below the order.
const highS = (sig: Uint8Array) => {
  const s = bytesToNumberLE(sig.subarray(32)) + Point.Fn.ORDER
  return concat(sig.subarray(0, 32), numberToBytesLE(s, 32))
}

const flip = (text: string, at: number) => {
  const b = fromB64u(text)
  b[at % b.length] ^= 1
  return b64u(b)
}

const without = (x: object, k: string) =>
  Object.fromEntries(Object.entries(x).filter(([name]) => name !== k))

const NAMES = [
  'Vera',
  '  Vera  ',
  'e\u0301cole',
  'a\u0000b\u001fc\u007fd\u0085e',
  'zero\u200bwidth\u200fmarks\u202e\u2066',
  '\u200b \u200b',
  '',
  'x'.repeat(40),
  '\ud83d\ude00'.repeat(40),
  `${'x'.repeat(31)} y`,
  'tab\there',
]

export const keysVectors = () => {
  const ik = key('ik vera')
  const dk = key('dk vera 1')
  const dk2 = key('dk vera 2')
  const other = key('ik mallory')
  const I = keyId(ik.pk)
  const msg = utf8('a message')
  const honest = sign(ik.sk, msg)

  const smallOrder = ED25519_TORSION_SUBGROUP.map(h => b64u(Buffer.from(h, 'hex')))
  const ids: unknown[] = [
    I,
    b64u(new Uint8Array(32)),
    b64u(new Uint8Array(31)),
    b64u(new Uint8Array(33)),
    `${I}=`,
    I.slice(0, 42),
    42,
    null,
    ...smallOrder,
    // y = 2 is not on the curve
    b64u(Uint8Array.from({ length: 32 }, (_, i) => (i === 0 ? 2 : 0))),
    // a non-canonical y (p + 3)
    b64u(Uint8Array.from({ length: 32 }, (_, i) => (i === 0 ? 0xf0 : i === 31 ? 0x7f : 0xff))),
  ]

  const cert = signCert(ik, dk.pk, AT, 'Browser')
  const longLabel = signCert(ik, dk.pk, AT, 'x'.repeat(100))
  const certBody = without(cert, 'sig')
  const certs: [string, unknown, string | undefined][] = [
    ['a certificate', cert, undefined],
    ['checked against its identity', cert, I],
    ['checked against another identity', cert, id('ik mallory')],
    ['a label cut at its limit', longLabel, undefined],
    ['an unknown field', { ...cert, note: 1 }, undefined],
    ['without its label', without(cert, 'label'), undefined],
    ['version 2', { ...cert, v: 2 }, undefined],
    ['a changed label', { ...cert, label: 'Phone' }, undefined],
    ['a changed signature', { ...cert, sig: flip(cert.sig, 40) }, undefined],
    [
      'signed by another key',
      { ...cert, sig: signTagged(other.sk, TAG.cert, certBody) },
      undefined,
    ],
    [
      'signed under the revocation tag',
      { ...cert, sig: signTagged(ik.sk, TAG.revoke, certBody) },
      undefined,
    ],
    ['a negative time', { ...cert, created: -1 }, undefined],
    ['a label over its limit', { ...cert, label: 'y'.repeat(65) }, undefined],
    ['a signature that is not base64url', { ...cert, sig: `${cert.sig.slice(0, -1)}=` }, undefined],
    ['not an object', [cert], undefined],
    [
      'a signature whose R has a small-order part',
      {
        ...cert,
        sig: b64u(torsioned(ik.sk, concat(utf8(TAG.cert), utf8(canonical(certBody))))),
      },
      undefined,
    ],
  ]

  const rev = signRevocation(ik, id('dk vera 1'), AT + 5)
  const revTo = signRevocation(ik, id('dk vera 1'), AT + 5, id('dk vera 2'))
  const revs: [string, unknown, string | undefined][] = [
    ['a revocation', rev, undefined],
    ['a revocation with a successor', revTo, I],
    ['against another identity', rev, id('ik mallory')],
    ['an unknown field', { ...rev, note: 1 }, undefined],
    ['a successor added after signing', { ...rev, successor: id('dk vera 2') }, undefined],
    ['a successor that is no key', { ...revTo, successor: 'x' }, undefined],
    ['a changed time', { ...rev, revoked_at: AT }, undefined],
  ]

  const profile = signProfile(ik, '  Vera  ', AT, '#a1b2c3')
  const plainProfile = signProfile(ik, 'Vera', AT)
  const badColor = signProfile(ik, 'Vera', AT, '#A1B2C3')
  const profiles: [string, unknown, string | undefined][] = [
    ['a profile with a color', profile, undefined],
    ['a profile without a color', plainProfile, I],
    ['a color the signer left out', badColor, undefined],
    ['against another identity', profile, id('ik mallory')],
    ['an unknown field', { ...profile, bio: 'x' }, undefined],
    ['a name that is not clean', { ...plainProfile, name: ' Vera' }, undefined],
    ['an empty name', { ...plainProfile, name: '' }, undefined],
    ['an upper-case color', { ...profile, color: '#A1B2C3' }, undefined],
    ['a changed name', { ...plainProfile, name: 'Wera' }, undefined],
  ]

  const next = key('ik vera next')
  const succ = signSuccession(ik, next, AT + 9)
  const successions: [string, unknown][] = [
    ['a succession', succ],
    ['an unknown field', { ...succ, note: 1 }],
    ['to the same key', { ...succ, new: succ.old }],
    ['signatures swapped', { ...succ, sig_old: succ.sig_new, sig_new: succ.sig_old }],
    ['a changed time', { ...succ, at: AT }],
  ]

  // ----- Hybrid keys -----
  const ikh = hybridPublicOf(ik.sk)
  const up = upgradeStatement(ik)
  const hcert = signHcert(ik, dk)
  const hmsg = utf8('a hybrid message')
  const hsig = hybridSign(dk.sk, hmsg)
  const dkh = hybridPublicOf(dk.sk)
  // A hybrid key holding vera's Ed25519 key beside mallory's lattice key.
  const mixed = concat(Uint8Array.of(SUITE.h1), ik.pk, hybridPublicOf(other.sk).subarray(33))
  const hybridProofs: [string, string, string, Uint8Array, unknown][] = [
    ['a statement and a hybrid certificate', I, id('dk vera 1'), up, hcert],
    ['for another device', I, id('dk vera 2'), up, hcert],
    ['for another identity', id('ik mallory'), id('dk vera 1'), up, hcert],
    ["another identity's statement", I, id('dk vera 1'), upgradeStatement(other), hcert],
    ['a cut statement', I, id('dk vera 1'), up.subarray(0, up.length - 1), hcert],
    ['an unknown field', I, id('dk vera 1'), up, { ...hcert, note: 1 }],
    [
      'the hybrid key of another device',
      I,
      id('dk vera 1'),
      up,
      { ...hcert, dkh: b64u(hybridPublicOf(dk2.sk)) },
    ],
    ['a changed signature', I, id('dk vera 1'), up, { ...hcert, sig: flip(hcert.sig, 100) }],
  ]
  const hybridKeys: [string, unknown, unknown][] = [
    ['the hybrid key of its id', I, b64u(ikh)],
    ['the hybrid key of another id', id('ik mallory'), b64u(ikh)],
    ["its Ed25519 key beside another's lattice key", I, b64u(mixed)],
    ['a classical key', I, b64u(concat(Uint8Array.of(SUITE.c1), ik.pk))],
    ['a cut key', I, b64u(ikh.subarray(0, ikh.length - 1))],
    ['padded text', I, `${b64u(ikh)}=`],
    ['not text', I, 7],
  ]

  // ----- Records of the key chain (v2) -----
  const rk = key('rk vera')
  const pk0 = key('pk0 vera')
  const cr = makeCreation(ik, rk, chainKey(pk0), AT)
  const h0 = headOf(cr)
  const r1 = makeRecovery(I, rk, h0, chainKey(key('pk1 vera')), [id('dk vera 2')], AT + 1)
  const cert2 = signCertV2(pk0, I, 0, id('dk vera 1'), AT, 'Browser')
  const certs2: [string, unknown, string | undefined][] = [
    ['a certificate', cert2, I],
    ['against another identity', cert2, id('ik mallory')],
    ['an unknown field', { ...cert2, note: 1 }, undefined],
    ['an epoch past the chain cap', { ...cert2, n: 9 }, undefined],
    ['the hybrid key of another primary', { ...cert2, pkh: hybridText(rk.sk) }, undefined],
    ['a changed label', { ...cert2, label: 'Phone' }, undefined],
    [
      'a classical signature',
      { ...cert2, sig: signTagged(pk0.sk, TAG2.cert, without(cert2, 'sig')) },
      undefined,
    ],
  ]
  const rev2 = signRevocationV2(pk0, I, id('pk0 vera'), 0, id('dk vera 1'), AT + 3)
  const rev2Rk = signRevocationV2(
    rk,
    I,
    id('pk0 vera'),
    0,
    id('dk vera 1'),
    AT + 3,
    id('dk vera 2')
  )
  const revs2: [string, unknown, string][] = [
    ['signed by the primary, checked under it', rev2, 'pk0 vera'],
    ['signed by the primary, checked under the recovery key', rev2, 'rk vera'],
    ['signed by the recovery key, checked under it', rev2Rk, 'rk vera'],
    ['an unknown field', { ...rev2, note: 1 }, 'pk0 vera'],
    ['a successor that is null', { ...rev2, successor: null }, 'pk0 vera'],
    ['a changed device', { ...rev2, dk: id('dk vera 2') }, 'pk0 vera'],
  ]
  const profile2 = signProfileV2(pk0, I, 0, 'Vera', AT, '#a1b2c3')
  const profiles2: [string, unknown][] = [
    ['a profile', profile2],
    ['an unknown field', { ...profile2, bio: 1 }],
    ['a color that is null', { ...profile2, color: null }],
    ['a changed name', { ...profile2, name: 'Wera' }],
  ]
  const nrk = key('rk vera next')
  const ncr = makeCreation(next, nrk, chainKey(key('pk0 vera next')), AT + 9)
  const s1 = signSuccessionV1(ik, nrk, ncr, AT + 9)
  const s2 = signSuccessionV2(rk, I, headOf(r1), nrk, ncr, AT + 9)
  const succ2: {
    name: string
    succ: unknown
    is1: boolean
    is2: boolean
    v1: boolean
    v2new: boolean
    v2: boolean
    by: boolean
    read: boolean
  }[] = (
    [
      ['a v1 succession', s1],
      ['a v2 succession', s2],
      ['a v1 with an unknown field', { ...s1, note: 1 }],
      ['a v2 with an unknown field', { ...s2, note: 1 }],
      ['a v2 whose head has an unknown field', { ...s2, head: { ...s2.head, x: 1 } }],
      ['a v2 naming another creation record', { ...s2, new_cr: h0.d }],
      ['a v1 with a changed time', { ...s1, at: AT }],
      ['a v2 with a changed time', { ...s2, at: AT }],
    ] as [string, unknown][]
  ).map(([name, x]) => ({
    name,
    succ: x,
    is1: isSuccessionV1(x),
    is2: isSuccessionV2(x),
    v1: verifySuccessionV1(x, ncr),
    v2new: verifySuccessionV2New(x, ncr),
    v2: verifySuccessionV2(x, ncr, hybridText(rk.sk)),
    by: isSuccessionV2(x) && succession2SignedBy(x, hybridText(ik.sk)),
    read: readSuccession({ succ: x, succ_cr: ncr }) !== null,
  }))

  const names = (list: string[]) => Object.fromEntries(list.map(n => [n, id(n)]))

  return {
    v: 1,
    tags: {
      ...TAG,
      upgrade: UPGRADE_CONTEXT,
      ...Object.fromEntries(Object.entries(TAG2).map(([k, v]) => [`v2 ${k}`, v])),
    },
    // Seeds and what they make: the Ed25519 key and its id, the hybrid key and its digests.
    seeds: ['ik vera', 'dk vera 1', 'ik mallory'].map(name => {
      const k = key(name)
      const h = hybridPublicOf(k.sk)
      return {
        name,
        sk: b64u(k.sk),
        pk: b64u(k.pk),
        id: keyId(k.pk),
        hybrid: b64u(h),
        pin: pinDigest(h),
        digest: keyDigest(hybridText(k.sk)),
        fingerprint: fingerprint(keyId(k.pk)),
        peer: peerId(k.pk),
        peers: peerIds(keyId(k.pk)),
      }
    }),
    ids: ids.map(x => ({ id: x, ok: isKeyId(x) })),
    // Ed25519 signatures under both checks: `cofactored` is every signature's, `strict` the
    // one of chain records and badge proofs.
    signatures: (
      [
        ['an honest signature', ik.pk, msg, honest],
        ['another message', ik.pk, utf8('another message'), honest],
        ['another key', other.pk, msg, honest],
        ['an R with a small-order part', ik.pk, msg, torsioned(ik.sk, msg)],
        ['an s at or past the group order', ik.pk, msg, highS(honest)],
        ['a short signature', ik.pk, msg, honest.subarray(0, 63)],
        ['a long signature', ik.pk, msg, concat(honest, Uint8Array.of(0))],
        ['a small-order key', Buffer.from(ED25519_TORSION_SUBGROUP[1], 'hex'), msg, honest],
        ['an empty message', ik.pk, new Uint8Array(0), sign(ik.sk, new Uint8Array(0))],
      ] as [string, Uint8Array, Uint8Array, Uint8Array][]
    ).map(([name, pk, m, sig]) => ({
      name,
      pk: b64u(pk),
      msg: b64u(m),
      sig: b64u(sig),
      cofactored: verify(pk, m, sig),
      strict: pk.length === 32 && sig.length === 64 && strict(classical(pk), m, classical(sig)).ok,
      job: runSigJob({ kind: 'ed25519', key: pk, msg: m, sig }),
    })),
    // A tag and a body, signed and checked both ways.
    tagged: (
      [
        ['a record', TAG.cert, { a: 1, b: 'two' }, ik],
        ['the body null', TAG.profile, null, ik],
        ['keys the signer wrote unsorted', TAG.offer, { z: 1, a: [true, null] }, dk],
      ] as [string, string, unknown, typeof ik][]
    ).map(([name, tag, body, by]) => {
      const sig = signTagged(by.sk, tag, body)
      const tsig = b64u(torsioned(by.sk, concat(utf8(tag), utf8(canonical(body)))))
      const hs = hybridSignTagged(by.sk, tag, body)
      return {
        name,
        tag,
        body,
        by: keyId(by.pk),
        signed: hex(concat(utf8(tag), utf8(canonical(body)))),
        sig,
        ok: verifyTagged(keyId(by.pk), tag, body, sig),
        strict: verifyTaggedStrict(keyId(by.pk), tag, body, sig),
        other_tag: verifyTagged(keyId(by.pk), TAG.peer, body, sig),
        torsioned: tsig,
        torsioned_ok: verifyTagged(keyId(by.pk), tag, body, tsig),
        torsioned_strict: verifyTaggedStrict(keyId(by.pk), tag, body, tsig),
        byh: hybridText(by.sk),
        hybrid: hs,
        hybrid_ok: verifyHybridTagged(hybridText(by.sk), tag, body, hs),
        hybrid_is: isHybridSig(hs),
        hybrid_cut: isHybridSig(hs.slice(0, -4)),
        hybrid_other_key: verifyHybridTagged(hybridText(other.sk), tag, body, hs),
      }
    }),
    certs: certs.map(([name, c, by]) => ({ name, cert: c, ik: by ?? null, ok: verifyCert(c, by) })),
    live: {
      certs: [cert, signCert(ik, dk2.pk, AT, 'Phone')],
      revocations: [rev],
      left: liveCerts([cert, signCert(ik, dk2.pk, AT, 'Phone')], [rev]).map(c => c.dk),
    },
    revocations: revs.map(([name, r, by]) => ({
      name,
      rev: r,
      ik: by ?? null,
      ok: verifyRevocation(r, by),
    })),
    profiles: profiles.map(([name, p, by]) => ({
      name,
      profile: p,
      ik: by ?? null,
      ok: verifyProfile(p, by),
    })),
    successions: successions.map(([name, s]) => ({ name, succ: s, ok: verifySuccession(s) })),
    names: NAMES.map(raw => ({ raw, clean: cleanName(raw) })),
    binding: [
      ['vera@chat.example.org', 1_762_400_000],
      ['v\u00e9ra@xn--e1afmkfd.example', 0],
    ].map(([sub, ts]) => ({
      sub,
      ts,
      message: hex(bindingMessage(sub as string, ts as number)),
      proof: bindingProof(ik, sub as string, ts as number),
    })),
    base32: [0, 1, 2, 3, 4, 5, 6, 32].map(n => {
      const b = bytesOfName('base32', n)
      return { bytes: hex(b), text: base32(b) }
    }),
    suffix: [0, 1, 3].map(n => {
      const text = withSuffix(peerId(dk.pk), n)
      return { n, id: text, base: baseId(text) }
    }),
    base_ids: ['rcp-abc', 'rcp-abc-1', 'rcp-abc-9', 'rcp-abc-0', 'rcp-abc-10', 'rcp-a-1-2'].map(
      text => ({ id: text, base: baseId(text) })
    ),
    join: ['', 'challenge', 'a.b.c'].map(challenge => ({
      dk: 'dk vera 1',
      id: peerId(dk.pk),
      challenge,
      token: joinToken(dk, peerId(dk.pk), challenge),
    })),
    // Hybrid keys: an identity's statement and a device's hybrid certificate.
    hybrid: {
      context: UPGRADE_CONTEXT,
      proofs: hybridProofs.map(([name, i, d, statement, cert_]) => {
        const proof = verifyHybrid(i, d, statement, cert_)
        return {
          name,
          ik: i,
          dk: d,
          up: b64u(statement),
          hcert: cert_,
          pin: proof ? pinDigest(proof.pin) : null,
          dkh: proof ? b64u(proof.dkh) : null,
        }
      }),
      keys: hybridKeys.map(([name, of, keyh]) => ({
        name,
        id: of,
        keyh,
        ok: hybridKeyOf(of, keyh) !== null,
      })),
      signatures: (
        [
          ['a hybrid signature', dkh, hmsg, hsig],
          ['another message', dkh, msg, hsig],
          ['another key', hybridPublicOf(dk2.sk), hmsg, hsig],
          ['a classical key', concat(Uint8Array.of(SUITE.c1), dk.pk), hmsg, hsig],
          ['a cut signature', dkh, hmsg, hsig.subarray(0, hsig.length - 1)],
          [
            'a changed lattice half',
            dkh,
            hmsg,
            hsig.map((b, i) => (i === hsig.length - 5 ? b ^ 1 : b)),
          ],
          ['a changed Ed25519 half', dkh, hmsg, hsig.map((b, i) => (i === 40 ? b ^ 1 : b))],
        ] as [string, Uint8Array, Uint8Array, Uint8Array][]
      ).map(([name, k, m, sig]) => ({
        name,
        key: b64u(k),
        msg: b64u(m),
        sig: b64u(sig),
        ok: verifyHybridSig(k, m, sig),
        job: runSigJob({ kind: 'h1', key: k, msg: m, sig }),
      })),
    },
    // Records of the key chain: certificates, revocations and profiles signed by a primary, and
    // successions.
    chain: {
      names: names(['ik vera', 'rk vera', 'pk0 vera', 'dk vera 1', 'dk vera 2', 'ik vera next']),
      cr,
      new_cr: ncr,
      certs: certs2.map(([name, c, by]) => ({
        name,
        cert: c,
        ik: by ?? null,
        ok: verifyCertV2(c, by),
      })),
      revocations: revs2.map(([name, r, by]) => ({
        name,
        rev: r,
        by: chainKey(key(by)),
        is: isRevocationV2(r, I),
        ok: verifyRevocationV2(r, chainKey(key(by)), I),
      })),
      profiles: profiles2.map(([name, p]) => ({ name, profile: p, ok: verifyProfileV2(p, I) })),
      successions: succ2,
    },
    safety: [
      { ik: I, rk: null, key: hex(safetyKey(I)), half: safetyHalf(I) },
      {
        ik: I,
        rk: id('rk vera'),
        key: hex(safetyKey(I, id('rk vera'))),
        half: safetyHalf(I, id('rk vera')),
      },
    ],
  }
}
