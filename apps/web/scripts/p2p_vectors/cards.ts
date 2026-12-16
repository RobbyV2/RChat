// Contact cards, raw DEFLATE and safety numbers: p2p/card.ts, p2p/inflate.ts, p2p/safety.ts.
import { deflateRawSync } from 'node:zlib'
import { b64u, canonicalBytes, utf8 } from '../../app/lib/p2p/canonical'
import {
  BAD_CARD,
  CARD_MAX,
  CERTS_MAX,
  checkCard,
  decodeCard,
  encodeCard,
  looksLikeCard,
  makeCard,
  PREFIX,
  type Card,
} from '../../app/lib/p2p/card'
import { inflateRaw, storeRaw } from '../../app/lib/p2p/inflate'
import { signCert } from '../../app/lib/p2p/keys'
import {
  checkVerifyCode,
  parseVerifyCode,
  safetyDigits,
  safetyGroups,
  verifyCheckText,
  verifyCode,
  VERIFY_PREFIX,
} from '../../app/lib/p2p/safety'
import { AT, bytesOfName, errorOf, hex, id, key, patternBytes } from './fixed'

const stored = (card: unknown) => PREFIX + b64u(storeRaw(canonicalBytes(card)))
const packed = (bytes: Uint8Array) => PREFIX + b64u(new Uint8Array(deflateRawSync(bytes)))

const be = (hexText: string) => Uint8Array.from(Buffer.from(hexText, 'hex'))

export const cardsVectors = async () => {
  const ik = key('ik vera')
  const certs = [1, 2, 3, 4, 5].map(n =>
    signCert(ik, key(`dk vera ${n}`).pk, AT + n, `Device ${n}`)
  )
  const card = makeCard(ik, [certs[0]], '  Vera  ', 'chat.example.org')
  const full = makeCard(ik, certs.slice(0, CERTS_MAX), 'Vera', 'chat.example.org')
  const others = signCert(key('ik mallory'), key('dk mallory 1').pk, AT, 'Other')
  const texts: [string, string][] = [
    ['a card, compressed', await encodeCard(card)],
    ['a card, stored', stored(card)],
    ['four certificates', await encodeCard(full)],
    ['spaces around it', `  ${stored(card)}\n`],
    ['a field this version does not know', stored({ ...card, avatar: 'x' })],
    ['five certificates', stored({ ...card, certs })],
    ['no certificates', stored({ ...card, certs: [] })],
    ['a certificate of another identity', stored({ ...card, certs: [others] })],
    ['a certificate with a field added', stored({ ...card, certs: [{ ...certs[0], x: 1 }] })],
    ['a name that is not clean', stored({ ...card, name: ' Vera' })],
    ['an empty name', stored({ ...card, name: '' })],
    ['an empty host', stored({ ...card, sig_host: '' })],
    ['a host of 254 characters', stored({ ...card, sig_host: 'h'.repeat(254) })],
    ['version 2', stored({ ...card, v: 2 })],
    ['JSON that is not canonical', PREFIX + b64u(storeRaw(utf8(JSON.stringify(card))))],
    ['not JSON', PREFIX + b64u(storeRaw(utf8('hello')))],
    ['more JSON than a card may hold', packed(canonicalBytes({ ...card, pad: 'x'.repeat(4096) }))],
    ['a longer text than a card may be', PREFIX + b64u(storeRaw(patternBytes(1, 1600)))],
    ['not deflate', `${PREFIX}AAAA`],
    ['not base64url', `${PREFIX}***`],
    ['another prefix', `rcp2.${stored(card).slice(PREFIX.length)}`],
    ['empty', ''],
  ]
  const cards = []
  for (const [name, text] of texts) {
    let read: Card | null = null
    let error: string | null = null
    try {
      read = await decodeCard(text)
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
    cards.push({ name, text, looks: looksLikeCard(text), card: read, error })
  }

  const inflated: [string, Uint8Array, number][] = [
    ['stored bytes', storeRaw(utf8('hello')), 100],
    ['an empty stored block', storeRaw(new Uint8Array(0)), 100],
    ['fixed codes', be('cb48cdc9c907003f'.slice(0, 14)), 100],
    ['compressed text', new Uint8Array(deflateRawSync(utf8('abcabcabcabc'.repeat(20)))), 1000],
    ['compressed noise', new Uint8Array(deflateRawSync(patternBytes(7, 3000))), 4096],
    ['zeros, at the cap', new Uint8Array(deflateRawSync(new Uint8Array(4096))), 4096],
    ['zeros, one past the cap', new Uint8Array(deflateRawSync(new Uint8Array(4097))), 4096],
    ['a megabyte of zeros', new Uint8Array(deflateRawSync(new Uint8Array(1 << 20))), 4096],
    [
      'a cut stream',
      new Uint8Array(deflateRawSync(utf8('abcabcabcabc'.repeat(20)))).subarray(0, 5),
      1000,
    ],
    ['bytes after the end', Uint8Array.from([...storeRaw(utf8('hi')), 0]), 100],
    ['a stored length that does not match', be('010500fbff68656c6c6f'), 100],
    ['a reserved block type', be('07'), 100],
    ['a distance before the start', be('4b040200'.slice(0, 6)), 100],
    ['empty', new Uint8Array(0), 100],
  ]

  const a = id('ik vera')
  const b = id('ik bob')
  const nonce = bytesOfName('verify nonce', 16)
  const code = verifyCode(a, b, nonce)
  const codes: [string, string][] = [
    ['a code', code],
    ['spaces around it', ` ${code} `],
    ['another prefix', `rcv2.${code.slice(VERIFY_PREFIX.length)}`],
    ['a fourth field', VERIFY_PREFIX + b64u(canonicalBytes({ a, b, n: b64u(nonce), x: 1 }))],
    ['a short nonce', verifyCode(a, b, nonce.subarray(0, 15))],
    ['a key that is none', VERIFY_PREFIX + b64u(canonicalBytes({ a: 'x', b, n: b64u(nonce) }))],
    [
      'JSON that is not canonical',
      VERIFY_PREFIX + b64u(utf8(JSON.stringify({ b, a, n: b64u(nonce) }))),
    ],
    ['over 400 characters', VERIFY_PREFIX + 'A'.repeat(400)],
    ['not base64url', `${VERIFY_PREFIX}***`],
  ]

  return {
    v: 1,
    prefix: PREFIX,
    card_max: CARD_MAX,
    certs_max: CERTS_MAX,
    bad_card: BAD_CARD,
    made: { card, canonical: hex(canonicalBytes(card)), stored: stored(card) },
    // Stored blocks: what an encoder without compression writes.
    store: [0, 1, 5, 65_535, 65_536, 70_000].map(n => {
      const data = patternBytes(n, n)
      const out = storeRaw(data)
      return {
        len: n,
        seed: n,
        out_len: out.length,
        head: hex(out.subarray(0, 5)),
        out: out.length <= 64 ? hex(out) : null,
      }
    }),
    cards,
    checked: [
      ['a card', card],
      ['a field this version does not know', { ...card, avatar: 'x' }],
      ['not an object', 'card'],
    ].map(([name, x]) => {
      const error = errorOf(() => checkCard(x))
      return { name, x, card: error === null ? checkCard(x) : null, error }
    }),
    inflate: inflated.map(([name, input, max]) => {
      let out: Uint8Array | null = null
      const error = errorOf(() => {
        out = inflateRaw(input, max)
      })
      const got = out as Uint8Array | null
      return {
        name,
        input: b64u(input),
        max,
        error,
        out_len: got ? got.length : null,
        out: got && got.length <= 300 ? b64u(got) : null,
      }
    }),
    safety: {
      prefix: VERIFY_PREFIX,
      pairs: [
        [a, b],
        [b, a],
        [a, a],
      ].map(([x, y]) => ({ a: x, b: y, digits: safetyDigits(x, y), groups: safetyGroups(x, y) })),
      code: { a, b, nonce: b64u(nonce), text: code },
      codes: codes.map(([name, text]) => ({
        name,
        text,
        parsed: parseVerifyCode(text),
        // Scanned by `b` of `a`, by `a` of `b`, and by `b` of someone else.
        by_b_of_a: checkVerifyCode(text, b, a),
        by_a_of_b: checkVerifyCode(text, a, b),
        by_b_of_other: checkVerifyCode(text, b, id('ik mallory')),
      })),
      texts: (['ok', 'not_them', 'not_me', 'bad'] as const).map(c => ({
        c,
        text: verifyCheckText(c),
      })),
    },
  }
}
