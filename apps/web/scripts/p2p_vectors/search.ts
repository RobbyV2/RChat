// Local search of p2p/search.ts: the words of a text, what a query matches, and the keyed rows
// of sealed rooms.
import { matches, words } from '../../app/lib/local_search'
import { LOCAL } from '../../app/lib/p2p/limits'
import { rowBytes } from '../../app/lib/p2p/search'
import { KEYED_MARK, keyedWords } from '../../app/lib/p2p/search_keys'
import { b64u } from '../../app/lib/p2p/canonical'
import { bytesOfName, digestOf } from './fixed'

const TEXTS = [
  'Hello, World! hello again',
  '',
  '   ',
  'needle needles Needlework hay haystack ab abc',
  'zo\u00eb Zoe ZO\u00cb zoe\u0308',
  'caf\u00e9 CAFE\u0301 \ufb01ne \u2460 \u00bd \uff21\uff22',
  'stra\u00dfe STRASSE \u0130stanbul \u03a3\u03af\u03c3\u03c5\u03c6\u03bf\u03c2',
  '\u4f60\u597d\u4e16\u754c \u3053\u3093\u306b\u3061\u306f \ud55c\uad6d\uc5b4',
  'emoji \ud83d\ude00 and \ud83d\udc68\u200d\ud83d\udc69\u200d\ud83d\udc67 words',
  'snake_case kebab-case dotted.name a1b2 42 3.14 1,000',
  "it's o\u2019clock don't",
  'x'.repeat(40) + ' ' + 'y'.repeat(32) + ' ' + 'z'.repeat(33),
  Array.from({ length: 300 }, (_, i) => `w${i}`).join(' '),
  'https://example.org/path?query=1#frag user@example.org',
  '\u0661\u0662\u0663 \u0e51\u0e52 \u216b',
]

const QUERIES: [string, string][] = [
  ['needle needles Needlework hay haystack ab abc', 'needle'],
  ['needle needles Needlework hay haystack ab abc', 'need'],
  ['needle needles Needlework hay haystack ab abc', 'ne'],
  ['needle needles Needlework hay haystack ab abc', 'ab'],
  ['needle needles Needlework hay haystack ab abc', 'a'],
  ['needle needles Needlework hay haystack ab abc', 'hay need'],
  ['needle needles Needlework hay haystack ab abc', 'hay missing'],
  ['needle needles Needlework hay haystack ab abc', ''],
  ['zo\u00eb', 'ZOE'],
  ['Zoe', 'zo\u00eb'],
  ['caf\u00e9', 'cafe'],
  ['one two', 'two one'],
]

export const searchVectors = () => {
  const cut = LOCAL.search
  const small = { word: 8, words: 4, exact: 2 }
  const key = bytesOfName('search key', 32)
  const room = digestOf('room sealed')
  const keyed = keyedWords(key, 3, cut.exact)
  const keyed1 = keyedWords(key, 1, 1)
  return {
    v: 1,
    cut: { word: cut.word, words: cut.words, exact: cut.exact },
    small,
    words: TEXTS.map(text => ({
      text: text.length <= 400 ? text : null,
      generated: text.length > 400 ? 'w0 w1 ... w299, joined by spaces' : null,
      words: words(text, cut),
      small: words(text, small),
    })),
    matches: QUERIES.map(([text, query]) => ({
      text,
      query,
      query_words: words(query, cut),
      ok: matches(text, words(query, cut), cut),
    })),
    keyed: {
      mark: KEYED_MARK,
      key: b64u(key),
      room,
      rows: [
        'a',
        'ab',
        'abc',
        'needle',
        'zoe',
        '\u4f60\u597d\u4e16',
        '\ud83d\ude00\ud83d\ude00\ud83d\ude00',
      ].map(word => ({
        word,
        // Under key id 3 with whole-word matching up to 2 characters, and under key id 1 up to 1.
        rows: keyed.rows(room, word),
        row: keyed.row(room, word),
        rows_exact_1: keyed1.rows(room, word),
      })),
    },
    row_bytes: [
      [[room, 'needle', digestOf('message')], '0001762400000000.0000000000003'],
      [[room, 'zo\u00eb\ud83d\ude00', digestOf('message')], ''],
    ].map(([k, v]) => ({
      key: k,
      value: v,
      bytes: rowBytes(k as [string, string, string], v as string),
    })),
  }
}
