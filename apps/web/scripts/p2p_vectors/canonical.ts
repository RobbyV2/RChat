// Canonical JSON, base64url and the byte helpers of p2p/canonical.ts.
import {
  b64u,
  bytesOf,
  canonical,
  equalBytes,
  fromB64u,
  isInt,
  nfc,
  parseCanonical,
} from '../../app/lib/p2p/canonical'
import { errorOf, hex } from './fixed'

// JSON texts as a peer could send them, each with its canonical form (null: refused) and
// whether the text itself is canonical.
const TEXTS: [string, string][] = [
  ['null', 'null'],
  ['booleans', '[true,false]'],
  ['an empty object', '{}'],
  ['an empty array', '[]'],
  ['zero', '0'],
  ['minus zero', '-0'],
  ['a negative integer', '-17'],
  ['the largest safe integer', '9007199254740991'],
  ['the smallest safe integer', '-9007199254740991'],
  ['one past the largest safe integer', '9007199254740992'],
  ['one past the smallest safe integer', '-9007199254740992'],
  ['a float', '1.5'],
  ['a float with an integer value', '1.0'],
  ['an exponent with an integer value', '1e3'],
  ['an exponent past the safe range', '1e21'],
  ['a small exponent', '1e-7'],
  ['a huge integer', '123456789012345678901234567890'],
  ['whitespace', ' { "a" : 1 } '],
  ['unsorted keys', '{"b":1,"a":2}'],
  ['sorted keys', '{"a":2,"b":1}'],
  ['duplicate keys', '{"a":1,"a":2}'],
  ['nested values', '{"z":[1,{"y":null,"x":[]}],"a":{"c":"d","b":true}}'],
  ['an empty key', '{"":1}'],
  ['keys ordered by code units, not code points', '{"\ud83d\ude00":1,"\uffff":2,"\ue000":3}'],
  ['astral keys in canonical order', '{"\ud83d\ude00":1,"\ue000":3,"\uffff":2}'],
  ['keys ordered by code units, escaped', '{"\\uffff":2,"\\ud83d\\ude00":1}'],
  ['keys that differ in case and digits', '{"a":1,"B":2,"10":3,"9":4,"_":5}'],
  ['a key that is a prefix of another', '{"ab":1,"a":2,"abc":3}'],
  ['control characters', '"\\u0000\\u0001\\b\\t\\n\\u000b\\f\\r\\u001f"'],
  ['quote, backslash and slash', '"\\"\\\\\\/"'],
  ['delete and the C1 range', '"\u007f\u0080\u009f"'],
  ['line and paragraph separators', '"\u2028\u2029"'],
  ['escapes of printable characters', '"\\u0041\\u00e9"'],
  ['an astral character', '"\ud83d\ude00"'],
  ['an escaped surrogate pair', '"\\ud83d\\ude00"'],
  ['a lone high surrogate', '"\\ud83d"'],
  ['a lone low surrogate', '"\\ude00"'],
  ['surrogates in the wrong order', '"\\ude00\\ud83d"'],
  ['a lone surrogate as a key', '{"\\ud800":1}'],
  ['an NFC string', '"\u00e9"'],
  ['a string that is not NFC', '"e\u0301"'],
  ['a key that is not NFC', '{"e\u0301":1}'],
  ['Hangul that is not NFC', '"\u1100\u1161"'],
  ['a byte order mark inside a string', '"\ufeff"'],
  ['not JSON', '{a:1}'],
  ['a trailing comma', '[1,]'],
  ['an empty text', ''],
  ['two values', '1 2'],
  ['a leading zero', '01'],
  ['a plus sign', '+1'],
]

// Texts for the strict base64url reader.
const B64: string[] = [
  '',
  'AA',
  'AAA',
  'AAAA',
  'A',
  'AAAAA',
  'AB',
  'AQ',
  'AAB',
  'AAE',
  '_-',
  '+/',
  'AA==',
  'AA=',
  ' AA',
  'AA\n',
  '\u00c0A',
  '_w',
  '__8',
  '____',
  'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8',
  'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=',
  'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh9',
]

const INTS: [string, number][] = [
  ['0', 0],
  ['-1', -1],
  ['1.5', 1.5],
  ['9007199254740991', Number.MAX_SAFE_INTEGER],
  ['9007199254740992', 2 ** 53],
]

export const canonicalVectors = () => ({
  v: 1,
  // `canonical`: the canonical text of the parsed value, null when parsing or encoding refuses.
  // `is`: whether `parseCanonical` takes the text as it is.
  texts: TEXTS.map(([name, json]) => {
    let value: unknown
    let parsed = true
    try {
      value = JSON.parse(json)
    } catch {
      parsed = false
    }
    let text: string | null = null
    if (parsed)
      try {
        text = canonical(value)
      } catch {
        text = null
      }
    return {
      name,
      json,
      canonical: text,
      utf8: text === null ? null : hex(new TextEncoder().encode(text)),
      is: errorOf(() => parseCanonical(json)) === null,
    }
  }),
  b64u: B64.map(text => {
    let bytes: string | null
    try {
      bytes = hex(fromB64u(text))
    } catch {
      bytes = null
    }
    return { text, bytes, is32: bytesOf(text, 32) !== null }
  }),
  encode: [0, 1, 2, 3, 4, 31, 32, 33].map(n => {
    const bytes = Uint8Array.from({ length: n }, (_, i) => (i * 37 + 251) & 255)
    return { bytes: hex(bytes), text: b64u(bytes) }
  }),
  ints: INTS.map(([json, n]) => ({ json, min0: isInt(n), min1: isInt(n, 1) })),
  nfc: ['e\u0301', '\u1100\u1161', 'A\u030a', 'plain', '\ufb01', '\u212b'].map(text => ({
    text,
    nfc: nfc(text),
  })),
  equal: [
    ['', ''],
    ['00', '00'],
    ['00', '01'],
    ['00', '0000'],
  ].map(([a, b]) => ({
    a,
    b,
    same: equalBytes(Buffer.from(a, 'hex'), Buffer.from(b, 'hex')),
  })),
})
