import { readFileSync } from 'node:fs'
import { assetPath } from '../../../scripts/p2p_vectors/areas'
import { P, rkey, type AclEv } from '../p2p/acl/rules'
import { ContentView, type ContentEv, type Hidden } from '../p2p/acl/visibility'
import { AclWorld, devOwner } from './p2p_acl_world'
import { prng } from './p2p_net'

// Content visibility for assets/p2p/visibility.json: content events made at random over the
// access traces of assets/p2p/acl.json and over a server with channels, roles, slow mode,
// timeouts and feature switches, with what the content view answers of each event, each device
// and each identity.

interface Trace {
  name: string
  events: AclEv[]
}

type Rand = () => number

const pick = <T>(rand: Rand, xs: readonly T[]) => xs[Math.floor(rand() * xs.length)]

const hiddenOut = (h: Hidden | null) => (h && h.why === 'cut' ? { why: 'cut', at: rkey(h.at) } : h)

const idOf = (m: ContentEv | null | undefined) => m?.id ?? null

// Everything the view answers about the held content, its devices and its identities.
export const answersOf = (v: ContentView, held: readonly ContentEv[], ids: readonly string[]) => {
  const devs = [...new Set(held.map(m => m.dev))].sort()
  return {
    events: held.map(m => {
      const e = v.editsOf(m)
      return {
        id: m.id,
        hidden: hiddenOut(v.hidden(m)),
        drop: v.dropKind(m),
        may: v.mayHide(m),
        self: v.selfRedacted(m),
        red: idOf(v.redactedBy(m)),
        pin: idOf(v.pinOf(m)),
        reacts: v.reactions(m).map(r => r.id),
        edits: [idOf(e.body), idOf(e.alts), idOf(e.cards)],
        hist: ids.map(X => (v.inHistory(m, X) ? 1 : 0)).join(''),
        everyone: v.mentionsEveryone(m),
        preview: v.previewChoice(m),
        cards: v.removedCards(m),
        polls: v.pollEffects(m),
        purged: v.purgedBy(m).map(t => t.id),
        publication: v.publication(m),
        groups: v.groupRights(m) ?? null,
        guest: v.guestOf(m),
      }
    }),
    devices: devs.map(d => ({
      dev: d,
      fork: v.forkPoint(d) === Infinity ? null : v.forkPoint(d),
      evidence: v.evidence(d),
      signed: v.evidence(d, true),
      pair: [...v.fcPair(d)].sort(),
    })),
    identities: ids.map(X => ({ id: X, wiped: v.wipedBy(X), last: v.lastIn(X, 'c0') })),
  }
}

// A content event of a random kind about the held content, at a random position.
function randomContent(w: AclWorld, rand: Rand, devs: readonly string[], i: number) {
  const dev = pick(rand, devs)
  const msgs = w.contents.filter(m => m.t === 'msg')
  const mine = w.contents.filter(m => m.dev === dev)
  const order = w.ref.order
  const o: { ap?: string[]; seq?: number; cprev?: string | null; ts?: number } = {}
  const r0 = rand()
  if (r0 < 0.3) o.ap = [pick(rand, order)]
  else if (r0 < 0.45) o.ap = [pick(rand, order), pick(rand, order)]
  if (mine.length && rand() < 0.08) o.seq = pick(rand, mine).seq
  if (rand() < 0.06) o.cprev = mine.length && rand() < 0.5 ? pick(rand, mine).id : null
  if (rand() < 0.2) o.ts = Math.floor(rand() * (i + 10) * 1000)
  const r = rand()
  const target = () => pick(rand, msgs).id
  if (r < 0.42 || !msgs.length)
    return w.content(dev, 'msg', { body: `m${i}`, ...(rand() < 0.1 ? { everyone: true } : {}) }, o)
  if (r < 0.52)
    return w.content(
      dev,
      'react',
      { target: target(), key: pick(rand, ['k', '❤', '❤️']), on: rand() < 0.8 },
      o
    )
  if (r < 0.62) return w.content(dev, 'redact', { target: target() }, o)
  if (r < 0.72) {
    const extra = rand()
    const c =
      extra < 0.2 ? { alts: { a: 'x' } } : extra < 0.35 ? { emb: [{ u: 'x' }] } : ({} as object)
    return w.content(dev, 'edit', { target: target(), body: `e${i}`, ...c }, o)
  }
  if (r < 0.8) return w.content(dev, 'pin', { target: target(), on: rand() < 0.8 }, o)
  if (r < 0.86) {
    const to = Math.floor(rand() * (i + 5) * 1000)
    return w.content(dev, 'purge', rand() < 0.5 ? { range: { to } } : { range: { to, from: 1 } }, o)
  }
  if (r < 0.93) return w.content(dev, 'unembed', { target: target(), noemb: rand() < 0.7 }, o)
  return w.content(dev, 'msg', { body: `r${i}`, reply: target() }, o)
}

// The members to ask about: every identity that signed something, sorted.
const identities = (w: AclWorld) => [...new Set(w.all.map(e => e.a))].sort()

const traceUniverse = (t: Trace, seed: number) => {
  const w = new AclWorld({ model: false })
  for (const e of t.events) {
    w.all.push(e)
    w.ref.receive(e)
  }
  w.ch = 'c0'
  const rand = prng(seed)
  const devs = [...new Set(t.events.map(e => e.dev))].sort()
  for (let i = 0; i < 24; i++) randomContent(w, rand, devs, i)
  return w
}

// A server with two channels, a moderator role, slow mode, a timeout, a wiping ban, a kick and
// switches turned off and on again, with content all along.
const serverUniverse = () => {
  const rand = prng(7)
  const w = new AclWorld({ model: false })
  w.genesis('O1', ['O'], P.Invite | P.ViewChannel | P.SendMessages)
  w.channel('O1')
  w.ok('O1', 'channel', { id: 'c1', name: 'c1' })
  const devs = ['O1', 'U1', 'V1', 'X1', 'Y1', 'Z1']
  for (const d of devs.slice(1)) {
    w.ok('O1', 'add', { to: devOwner(d) })
    w.ok(d, 'join')
  }
  const mod = w.ok('O1', 'role_create', { pos: 2, bits: P.ManageMessages | P.MentionEveryone }).id
  w.ok('O1', 'assign', { to: devOwner('V1'), role: mod })
  let ts = 1000
  const steps: Record<number, () => void> = {
    20: () => w.ok('O1', 'channel', { id: 'c0', name: 'c0', slow: 10 }),
    40: () => w.ok('O1', 'timeout', { to: devOwner('X1'), until: ts + 4000 }),
    60: () => w.ok('O1', 'chfeatures', { ch: 'c0', sw: { reactions: false, pins: false } }),
    80: () => w.ok('O1', 'ban', { to: devOwner('Z1'), wipe: true }),
    100: () => w.ok('O1', 'chfeatures', { ch: 'c0', sw: { reactions: true, pins: true } }),
    120: () => w.ok('O1', 'kick', { to: devOwner('Y1') }),
    140: () => w.ok('O1', 'features', { sw: { edits: false } }),
    150: () => w.ok('O1', 'channel', { id: 'c0', name: 'c0', slow: 0 }),
  }
  for (let i = 0; i < 180; i++) {
    steps[i]?.()
    ts += Math.floor(rand() * 2500)
    const dev = pick(rand, devs)
    const msgs = w.contents.filter(m => m.t === 'msg')
    const r = rand()
    const ch = rand() < 0.8 ? 'c0' : 'c1'
    const o = { ts }
    if (r < 0.5 || !msgs.length)
      w.content(dev, 'msg', { body: `m${i}`, ch, ...(rand() < 0.1 ? { everyone: true } : {}) }, o)
    else {
      const t = pick(rand, msgs)
      const c = { target: t.id, ch: t.c?.ch }
      if (r < 0.62) w.content(dev, 'react', { ...c, key: 'k', on: rand() < 0.8 }, o)
      else if (r < 0.72) w.content(pick(rand, [dev, 'V1', 'O1']), 'redact', c, o)
      else if (r < 0.82) w.content(dev, 'edit', { ...c, body: `e${i}` }, o)
      else if (r < 0.9) w.content(pick(rand, ['V1', 'O1', dev]), 'pin', { ...c, on: true }, o)
      else if (r < 0.95)
        w.content(
          pick(rand, ['V1', dev]),
          'purge',
          { ch: t.c?.ch, range: { from: ts - 6000, to: ts - 3000 } },
          o
        )
      else w.content(dev, 'msg', { body: `r${i}`, ch, here: true, roles: [mod] }, o)
    }
  }
  return w
}

// What differs from nothing: fields that are null, false, empty or absent are left out.
const compact = (x: Record<string, unknown>) =>
  Object.fromEntries(
    Object.entries(x).filter(
      ([, v]) => v !== null && v !== undefined && v !== false && !(Array.isArray(v) && !v.length)
    )
  )

// The universe's content and the view's answers (ACL events: the trace's, or its own in receipt
// order).
const universeOf = (name: string, w: AclWorld, trace: boolean) => {
  const ids = identities(w)
  const a = answersOf(new ContentView(w.ref.acl, w.contents), w.contents, ids)
  return {
    name,
    ...(trace ? {} : { acl: w.all }),
    content: w.contents,
    ids,
    events: a.events.map(compact),
    devices: a.devices.map(compact),
    identities: a.identities.map(compact),
  }
}

export const visibilityVectors = () => {
  const { traces } = JSON.parse(readFileSync(assetPath('acl'), 'utf8')) as { traces: Trace[] }
  return {
    v: 1,
    binds: 'a device belongs to the identity its name starts with; a relayed record to its relayer',
    universes: [
      universeOf('server', serverUniverse(), false),
      ...traces.map((t, i) => universeOf(t.name, traceUniverse(t, i + 1), true)),
    ],
  }
}
