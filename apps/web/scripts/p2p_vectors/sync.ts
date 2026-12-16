// The codecs sync runs on: set reconciliation, the have filter, presence claims, the gossip
// order and blob roots.
import { sha256 } from '../../app/lib/crypto/hash'
import { b64u, utf8 } from '../../app/lib/p2p/canonical'
import { rankCandidates, salted, weightOf, type Candidate } from '../../app/lib/p2p/gossip'
import {
  BLOCK,
  blobRoot,
  blobRootOf,
  blockCount,
  EMPTY_ROOT,
  HASH_PAGE,
  hashBytes,
  TAG_BLOB,
} from '../../app/lib/p2p/hashing'
import { haveFilter, readHaveFilter } from '../../app/lib/p2p/have_filter'
import { signTagged, verifyTagged } from '../../app/lib/p2p/keys'
import {
  HOPS_MAX,
  Presence,
  PRESENCE_MAX,
  PRESENCE_TAG,
  presenceBody,
  type Entry,
  type Signed,
} from '../../app/lib/p2p/presence'
import {
  answer,
  ASK_MAX,
  BRANCH,
  IDS_MAX,
  IdSet,
  LEAF,
  opening,
  parseRanges,
  RANGES_MAX,
  Reconciler,
  type Range,
} from '../../app/lib/p2p/reconcile'
import { digestOf, id, key, patternBytes } from './fixed'

const ids = (label: string, from: number, to: number) =>
  Array.from({ length: to - from }, (_, i) => digestOf(`${label} ${from + i}`))

const setDigest = (list: Iterable<string>) => b64u(sha256(utf8([...list].sort().join('\n'))))

// A whole run between an asking set and an answering one: every frame both ways.
const runOf = (name: string, mine: string[], theirs: string[]) => {
  const a = new IdSet(mine)
  const b = new IdSet(theirs)
  const r = new Reconciler(a)
  const frames: { ask: Range[]; answer: Range[] }[] = []
  for (let q = r.next(); q; q = r.next()) {
    const got = answer(b, q)
    frames.push({ ask: q, answer: got })
    r.take(got)
  }
  return {
    name,
    mine: mine.length <= 80 ? mine : null,
    theirs: theirs.length <= 80 ? theirs : null,
    // Sets too big to list are `digestOf("<label> <n>")` for n in [from, to).
    mine_digest: setDigest(mine),
    theirs_digest: setDigest(theirs),
    frames: frames.length <= 6 ? frames : null,
    frames_digest: b64u(sha256(utf8(JSON.stringify(frames)))),
    rounds: r.frames,
    levels: r.levels,
    need: [...r.need].sort(),
    have: [...r.have].sort(),
  }
}

const reconcile = () => {
  const base = ids('rec', 0, 200)
  const small = ids('rec', 0, 5)
  const set = new IdSet(base)
  const bound = (r: Range[]) => r.map(x => [x.lo, x.hi])
  return {
    sizes: {
      branch: BRANCH,
      leaf: LEAF,
      ask_max: ASK_MAX,
      ranges_max: RANGES_MAX,
      ids_max: IDS_MAX,
    },
    // Sets are named by their label and range: the ids are `digestOf(label + " " + n)`, which is
    // base64url(SHA-256("rchat-p2p-vector id " + label + " " + n)).
    generator: 'base64url(SHA-256("rchat-p2p-vector id <label> <n>"))',
    fingerprints: [
      { ids: [], fp: new IdSet([]).fp(0, 0) },
      {
        ids: small,
        sorted: new IdSet(small).ids,
        fp: new IdSet(small).fp(0, 5),
        first2: new IdSet(small).fp(0, 2),
      },
      {
        ids: ['not-an-id', 'x', ''],
        sorted: new IdSet(['not-an-id', 'x', '']).ids,
        fp: new IdSet(['not-an-id', 'x', '']).fp(0, 3),
      },
      {
        ids: [...small, small[0]],
        sorted: new IdSet([...small, small[0]]).ids,
        fp: new IdSet([...small, small[0]]).fp(0, 5),
      },
    ],
    opening: { label: 'rec', from: 0, to: 200, ranges: opening(set) },
    openings: [0, 1, 2, 15, 16, 17, 64, 65].map(n => ({
      label: 'rec',
      from: 0,
      to: n,
      bounds: bound(opening(new IdSet(ids('rec', 0, n)))),
      fps: opening(new IdSet(ids('rec', 0, n))).map(r => r.fp),
    })),
    at: ['', 'A', small[2], `${small[2]}x`, '~', '_'].map(b => ({
      bound: b,
      at: new IdSet(small).at(b),
    })),
    runs: [
      runOf('equal sets', small, small),
      runOf('an empty asker', [], small),
      runOf('an empty answerer', small, []),
      runOf('both empty', [], []),
      runOf(
        'one id each way',
        [...ids('rec', 0, 40), digestOf('only mine')],
        [...ids('rec', 0, 40), digestOf('only theirs')]
      ),
      runOf('a leaf-sized difference', ids('rec', 0, 64), ids('rec', 32, 96)),
      runOf('one more than a leaf', ids('rec', 0, 65), ids('rec', 0, 66)),
      runOf(
        '2000 ids with 30 apart',
        [...ids('rec', 0, 2000), ...ids('mine', 0, 15)],
        [...ids('rec', 0, 2000), ...ids('theirs', 0, 15)]
      ),
      runOf('disjoint sets of 500', ids('left', 0, 500), ids('right', 0, 500)),
      runOf('a subset', ids('rec', 0, 300), ids('rec', 0, 1500)),
    ],
    // Frames as a peer could send them: the ranges read (unknown fields left out), or null for
    // a malformed known field.
    parsed: (
      [
        ['an opening', opening(set), undefined],
        ['an unknown field', [{ lo: '', hi: null, fp: set.fp(0, 200), later: 1 }], undefined],
        ['ids', [{ lo: '', hi: 'B', ids: small }], undefined],
        ['neither a fingerprint nor ids', [{ lo: '', hi: null }], undefined],
        ['bounds in the wrong order', [{ lo: 'B', hi: 'A', fp: set.fp(0, 1) }], undefined],
        ['equal bounds', [{ lo: 'A', hi: 'A', fp: set.fp(0, 1) }], undefined],
        ['an empty upper bound', [{ lo: '', hi: '', fp: set.fp(0, 1) }], undefined],
        ['a bound with a character outside the alphabet', [{ lo: 'a b', hi: null }], undefined],
        ['a bound of 65 characters', [{ lo: 'a'.repeat(65), hi: null }], undefined],
        ['a fingerprint of the wrong length', [{ lo: '', hi: null, fp: 'AAAA' }], undefined],
        ['an id that is no event id', [{ lo: '', hi: null, ids: ['x'] }], undefined],
        ['a lower bound that is null', [{ lo: null, hi: null }], undefined],
        ['without an upper bound', [{ lo: '' }], undefined],
        [
          'more ranges than the cap',
          [
            { lo: '', hi: 'B' },
            { lo: 'B', hi: null },
          ],
          1,
        ],
        [
          'more ids than a frame may carry',
          Array.from({ length: 17 }, (_, i) => ({
            lo: i ? `r${i}` : '',
            hi: `r${i + 1}`,
            ids: ids('many', i * 64, i * 64 + 64),
          })),
          undefined,
        ],
        ['not a list', { lo: '', hi: null }, undefined],
        ['an empty list', [], undefined],
      ] as [string, unknown, number | undefined][]
    ).map(([name, x, max]) => ({
      name,
      x: JSON.stringify(x).length <= 4000 ? x : null,
      max: max ?? null,
      parsed:
        JSON.stringify(x).length <= 4000
          ? parseRanges(x, max)
          : parseRanges(x, max) === null
            ? null
            : 'taken',
    })),
  }
}

const filters = () => ({
  made: [0, 1, 3, 4, 5, 16, 100, 256, 300].map(n => {
    const list = ids('have', 0, n)
    const text = haveFilter(list)
    const has = readHaveFilter(text)!
    const probes = ids('probe', 0, 64)
    return {
      label: 'have',
      n,
      filter: text,
      // Whether each id of `digestOf("probe <i>")`, i in [0, 64), reads as held.
      probes: probes.map(p => (has(p) ? '1' : '0')).join(''),
      all_held: list.slice(0, 256).every(has),
    }
  }),
  read: [
    '',
    'AAAA',
    'AAAAAAAAAAA',
    'AAAAAAAAAAAA',
    'AAAAAAAAAAAAAAAA',
    '*',
    7,
    null,
    'A'.repeat(683),
    'A'.repeat(684),
  ].map(raw => ({ raw, ok: readHaveFilter(raw) !== null })),
})

type Op =
  | ['seen', string, number, number]
  | ['proven', string, number, number, number]
  | ['take', Entry[], number]
  | ['take_signed', Signed[], number, string[]]
  | ['frame', string, number, boolean?]
  | ['signed_frame', string, number, number | null]
  | ['online', number]
  | ['prune', number]
  | ['forget', string]
  | ['newer', string, number]

// A presence table driven op by op, with what each op answers. Links are named; `only` and the
// proof check are given as lists.
const presenceTrace = (name: string, ttl: number, max: number, step: number, ops: Op[]) => {
  const me = id('ik me')
  const p = new Presence(me, ttl, max, step)
  const links = new Map<string, object>()
  const link = (n: string) => {
    let l = links.get(n)
    if (!l) links.set(n, (l = {}))
    return l
  }
  const proof = (ik: string, n: number) => ({ n, dk: id(`dk of ${ik}`), sig: `sig ${n}` })
  return {
    name,
    me,
    ttl,
    max,
    step,
    ops: ops.map(op => {
      switch (op[0]) {
        case 'seen':
          p.seen(op[1], op[2], op[3])
          return { op, out: null }
        case 'proven':
          return { op, out: p.proven(op[1], op[2], op[3], proof(op[1], op[4])) }
        case 'take':
          return { op, out: p.take(op[1], op[2]) }
        case 'take_signed':
          return { op, out: p.takeSigned(op[1], op[2], e => !op[3].includes(e[0])) }
        case 'frame':
          return { op, out: p.frame(link(op[1]), op[2], op[3] ?? true) }
        case 'signed_frame':
          return {
            op,
            out: p.signedFrame(link(op[1]), op[2], op[3] === null ? null : proof(me, op[3])),
          }
        case 'online':
          return { op, out: [...p.online(op[1])].sort() }
        case 'prune':
          return { op, out: p.prune(op[1]) }
        case 'forget':
          p.forget(link(op[1]))
          return { op, out: null }
        case 'newer':
          return { op, out: p.newer(op[1], op[2]) }
      }
    }),
  }
}

const presence = () => {
  const who = (n: number) => id(`ik p${n}`)
  const me = id('ik me')
  const signed = (ik: string, age: number, hops: number, n: number): Signed => [
    ik,
    age,
    hops,
    n,
    id(`dk of ${ik}`),
    `sig ${n}`,
  ]
  const room = digestOf('room presence')
  const k = key('dk vera 1')
  const body = presenceBody(room, id('ik vera'), 1_762_400_000_000)
  const sig = signTagged(k.sk, PRESENCE_TAG, body)
  return {
    hops_max: HOPS_MAX,
    frame_max: PRESENCE_MAX,
    claim: {
      tag: PRESENCE_TAG,
      body,
      dk: id('dk vera 1'),
      sig,
      ok: verifyTagged(id('dk vera 1'), PRESENCE_TAG, body, sig),
      other_room: verifyTagged(
        id('dk vera 1'),
        PRESENCE_TAG,
        presenceBody(digestOf('x'), id('ik vera'), 1_762_400_000_000),
        sig
      ),
    },
    traces: [
      presenceTrace('claims heard and passed on', 60_000, 4, 5000, [
        ['seen', who(1), 1000, 0],
        ['seen', who(2), 1500, 1],
        ['seen', who(1), 900, 0],
        ['seen', who(1), 1000, 2],
        ['seen', me, 2000, 0],
        ['online', 2000],
        ['frame', 'a', 2000],
        ['frame', 'a', 2100],
        ['seen', who(3), 2200, 0],
        ['seen', who(1), 2300, 1],
        ['frame', 'a', 2400],
        ['frame', 'b', 2400],
        ['frame', 'b', 2500, false],
        [
          'take',
          [
            [who(4), 100, 1],
            [who(5), 70_000, 1],
            [who(6), 64_999, 1],
            [who(7), 0, 9],
            [me, 0, 0],
            [who(1), 50, 0],
          ],
          3000,
        ],
        ['take', [[who(4), 10, 1]], 3100],
        ['online', 3100],
        ['seen', who(8), 3200, 8],
        ['frame', 'c', 3300],
        ['frame', 'c', 3300],
        ['frame', 'c', 3300],
        ['forget', 'c'],
        ['frame', 'c', 3300],
        ['online', 62_000],
        ['prune', 62_000],
        ['prune', 62_000],
        ['online', 70_000],
        ['prune', 200_000],
        ['frame', 'a', 200_000],
      ]),
      presenceTrace('more members than a frame holds', 60_000, 3, 0, [
        ...Array.from({ length: 8 }, (_, i): Op => ['seen', who(10 + i), 1000 + i, i % 3]),
        ['frame', 'a', 2000],
        ['frame', 'a', 2000],
        ['frame', 'a', 2000],
        ['frame', 'a', 2000],
        ['frame', 'b', 2000],
        ['frame', 'b', 2000],
        ['seen', who(12), 2500, 0],
        ['frame', 'a', 3000],
        ['frame', 'b', 3000],
      ]),
      presenceTrace('signed claims', 60_000, 4, 5000, [
        ['newer', who(1), 1000],
        [
          'take_signed',
          [
            signed(who(1), 100, 0, 9000),
            signed(who(2), 100, 1, 9000),
            signed(who(3), 100, 1, 9000),
          ],
          10_000,
          [who(3)],
        ],
        ['newer', who(1), 9000],
        ['newer', who(1), 9001],
        ['newer', me, 1],
        ['take_signed', [signed(who(1), 0, 0, 9000)], 10_500, []],
        ['take_signed', [signed(who(1), 0, 0, 9500)], 10_500, []],
        ['take_signed', [signed(who(4), 0, 0, 200_000)], 10_500, []],
        ['take_signed', [signed(who(5), 0, 9, 10_000)], 10_500, []],
        ['take_signed', [signed(who(6), 0, 1, 1)], 100_000, []],
        ['take_signed', [signed(me, 0, 0, 10_400)], 10_500, []],
        ['online', 10_600],
        ['seen', who(7), 10_600, 0],
        ['signed_frame', 'a', 10_700, 10_700],
        ['signed_frame', 'a', 10_800, null],
        ['frame', 'b', 10_800],
        ['proven', who(1), 10_000, 2, 9600],
        ['proven', who(1), 10_900, 2, 9600],
        ['proven', who(1), 10_900, 2, 9700],
        ['signed_frame', 'a', 11_000, 11_000],
      ]),
    ],
  }
}

const gossip = () => {
  const list: Candidate[] = Array.from({ length: 12 }, (_, i) => ({
    ik: id(`ik g${i}`),
    shared: i % 4,
    moderator: i % 5 === 0,
    live: i % 3 === 0,
    ...(i % 2 ? { up: i * 25 * 60_000 } : {}),
  }))
  return {
    salted: [
      ['', ''],
      ['salt', ''],
      ['', id('ik g0')],
      ['2026-12-15', id('ik g0')],
      ['2026-12-15', id('ik g1')],
      ['\u00e9\ud83d\ude00', 'x'],
    ].map(([salt, ik]) => ({ salt, ik, value: salted(salt, ik) })),
    weights: list.map(c => ({ c, weight: weightOf(c) })),
    ranked: ['a', 'b', '2026-12-15'].map(salt => ({
      salt,
      order: rankCandidates(list, salt).map(c => c.ik),
    })),
  }
}

const hashing = async () => {
  const sizes = [0, 1, 1000, BLOCK - 1, BLOCK, BLOCK + 1, 3 * BLOCK, 3 * BLOCK + 77]
  const files = []
  for (const size of sizes) {
    // The file is `patternBytes(seed = size, size)`: x0 = seed * 2654435761 mod 2^32, then for
    // every byte x = x * 1664525 + 1013904223 mod 2^32 and the byte is x >> 24.
    const data = patternBytes(size, size)
    const h = await hashBytes(data)
    const flat = Buffer.concat(h.blocks.map(b => Buffer.from(b, 'base64url')))
    files.push({
      size,
      seed: size,
      blocks: blockCount(size),
      root: h.h,
      hashes: h.blocks,
      root_of_flat: blobRootOf(size, flat),
    })
  }
  return {
    tag: TAG_BLOB,
    block: BLOCK,
    hash_page: HASH_PAGE,
    empty_root: EMPTY_ROOT,
    empty: blobRoot(0, []),
    files,
    // A root binds the size too.
    other_size: blobRoot(2, [sha256(patternBytes(1, 1))]),
    counts: [0, 1, BLOCK, BLOCK + 1, 5 * BLOCK - 1, 2 ** 40].map(size => ({
      size,
      blocks: blockCount(size),
    })),
  }
}

export const reconcileVectors = () => ({ v: 1, ...reconcile() })
export const filtersVectors = () => ({ v: 1, ...filters() })
export const presenceVectors = () => ({ v: 1, ...presence() })
export const gossipVectors = () => ({ v: 1, ...gossip() })
export const hashingVectors = async () => ({ v: 1, ...(await hashing()) })
