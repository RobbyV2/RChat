import { describe, expect, test } from 'bun:test'
import { b64u, randomBytes } from '../p2p/canonical'
import { Gossip } from '../p2p/gossip'
import { keyId, publicOf } from '../p2p/keys'
import type { Message } from '../p2p/frames'
import type { Session } from '../p2p/session'
import type { Link } from '../p2p/sync'
import { ManualClock, settle } from './p2p_net'

// Appearing offline in a P2P server: the real Gossip of three members over simulated sessions.
// Ann links with Bob and with Cid; Bob and Cid have no session with each other.

class SimSession {
  state = 'ready'
  strikes = 0
  sent: Message[] = []
  private handlers = new Map<string, (m: Message, s: Session) => void>()
  private closeFns: (() => void)[] = []
  other: SimSession | null = null

  constructor(readonly remote: { ik: string }) {}

  on(t: string, fn: (m: Message, s: Session) => void) {
    this.handlers.set(t, fn)
    return this
  }

  onClose(fn: () => void) {
    this.closeFns.push(fn)
  }

  strike() {
    this.strikes += 1
  }

  send(m: Message) {
    const o = this.other
    this.sent.push(m)
    if (this.state !== 'ready' || !o) return Promise.resolve()
    const copy = JSON.parse(JSON.stringify(m)) as Message
    queueMicrotask(() => {
      if (o.state === 'ready') o.handlers.get(copy.t)?.(copy, o as unknown as Session)
    })
    return Promise.resolve()
  }

  // A frame as a peer could send it, whatever our own code would write.
  hear(m: Message) {
    this.handlers.get(m.t)?.(m, this as unknown as Session)
  }

  close() {
    for (const s of [this, this.other]) {
      if (!s || s.state === 'closed') continue
      s.state = 'closed'
      for (const fn of s.closeFns) fn()
    }
  }
}

interface SimNode {
  ik: string
  gossip: Gossip
  sessions: Map<string, SimSession>
  links: Map<SimSession, Link>
  hides: Set<string>
  changed: number
}

const world = () => {
  const clock = new ManualClock()
  const room = b64u(randomBytes(32))
  const other = b64u(randomBytes(32))
  // Members are identity keys on the wire; the tests read them by name.
  const names = new Map(['ann', 'bob', 'cid'].map(name => [keyId(publicOf(randomBytes(32))), name]))
  const members = [...names.keys()]
  // Rooms whose members cannot appear offline.
  const showsEveryone = new Set<string>()
  const make = (ik: string): SimNode => {
    const node: SimNode = {
      ik,
      sessions: new Map(),
      links: new Map(),
      hides: new Set(),
      changed: 0,
      gossip: null as unknown as Gossip,
    }
    node.gossip = new Gossip({
      clock,
      random: () => 0.5,
      me: () => ik,
      rooms: () => [room],
      members: () => members.filter(x => x !== ik),
      may: (r, who) => (r === room && members.includes(who) ? 'full' : false),
      shared: () => 1,
      moderator: () => false,
      sessions: who => {
        const s = node.sessions.get(who)
        return s && s.state === 'ready' ? [s as unknown as Session] : []
      },
      certs: who => ({ ik: who, certs: [] }),
      link: s => {
        const sim = s as unknown as SimSession
        const have = node.links.get(sim)
        if (have) return have
        const l = { session: s, ik: sim.remote.ik, room } as unknown as Link
        node.links.set(sim, l)
        return l
      },
      unlink: s => void node.links.delete(s as unknown as SimSession),
      links: () => [...node.links.values()],
      linksOn: s => [...node.links.values()].filter(l => (l.session as unknown) === s),
      onPresence: () => {
        node.changed += 1
      },
      hides: r => node.hides.has(r) && !showsEveryone.has(r),
      canHide: r => !showsEveryone.has(r),
      onTyping: () => {},
    })
    return node
  }
  const [ann, bob, cid] = members.map(make)
  const connect = (a: SimNode, b: SimNode) => {
    const sa = new SimSession({ ik: b.ik })
    const sb = new SimSession({ ik: a.ik })
    sa.other = sb
    sb.other = sa
    a.sessions.set(b.ik, sa)
    b.sessions.set(a.ik, sb)
    for (const [n, s] of [
      [a, sa],
      [b, sb],
    ] as const) {
      n.gossip.attach(s as unknown as Session)
      s.onClose(() => {
        n.sessions.delete(s.remote.ik)
        n.links.delete(s)
      })
    }
    // Both ends hold a link of the room, as after a link request the other side took.
    a.links.set(sa, { session: sa, ik: b.ik, room } as unknown as Link)
    b.links.set(sb, { session: sb, ik: a.ik, room } as unknown as Link)
    a.gossip.ready(sa as unknown as Session)
    b.gossip.ready(sb as unknown as Session)
    return [sa, sb] as const
  }
  // One presence report from everyone, as the gossip timer sends them.
  const report = async () => {
    for (const n of [ann, bob, cid])
      (n.gossip as unknown as { sendPresence(): void }).sendPresence()
    await settle()
  }
  const online = (n: SimNode) => [...n.gossip.online(room)].map(ik => names.get(ik)).sort()
  return { clock, room, other, ann, bob, cid, connect, report, online, showsEveryone }
}

describe('appearing offline in a P2P server', () => {
  test('a member who appears offline shows to nobody, first hand or reported', async () => {
    const w = world()
    w.connect(w.ann, w.bob)
    w.connect(w.ann, w.cid)
    await settle()
    await w.report()
    expect(w.online(w.bob)).toEqual(['ann', 'bob', 'cid'])
    w.ann.hides.add(w.room)
    w.ann.gossip.tellHiding()
    await settle()
    await w.report()
    expect(w.online(w.ann)).toEqual(['bob', 'cid'])
    expect(w.online(w.bob)).toEqual(['bob', 'cid'])
    expect(w.online(w.cid)).toEqual(['bob', 'cid'])
    w.ann.hides.delete(w.room)
    w.ann.gossip.tellHiding()
    await settle()
    expect(w.online(w.bob)).toEqual(['ann', 'bob', 'cid'])
    expect(w.online(w.ann)).toEqual(['ann', 'bob', 'cid'])
  })

  test('peers leave a hidden member out of what they report to others', async () => {
    const w = world()
    w.bob.hides.add(w.room)
    w.connect(w.ann, w.bob)
    w.connect(w.ann, w.cid)
    await settle()
    await w.report()
    expect(w.online(w.ann)).toEqual(['ann', 'cid'])
    expect(w.online(w.cid)).toEqual(['ann', 'cid'])
    expect(w.online(w.bob)).toEqual(['ann', 'cid'])
  })

  test('a session that opens hears it at once, before any presence report', async () => {
    const w = world()
    w.bob.hides.add(w.room)
    const [, toAnn] = w.connect(w.ann, w.bob)
    expect(toAnn.sent[0]).toEqual({ t: 'ghide', rooms: [w.room] })
    await settle()
    expect(w.online(w.ann)).toEqual(['ann'])
    expect(w.ann.changed).toBeGreaterThan(0)
  })

  test('a server that shows everyone connected ignores it', async () => {
    const w = world()
    w.bob.hides.add(w.room)
    w.connect(w.ann, w.bob)
    w.connect(w.ann, w.cid)
    await settle()
    await w.report()
    expect(w.online(w.cid)).toEqual(['ann', 'cid'])
    w.showsEveryone.add(w.room)
    await w.report()
    expect(w.online(w.ann)).toEqual(['ann', 'bob', 'cid'])
    expect(w.online(w.cid)).toEqual(['ann', 'bob', 'cid'])
    expect(w.online(w.bob)).toEqual(['ann', 'bob', 'cid'])
  })

  test('rooms the peer is not in are never named and never taken', async () => {
    const w = world()
    w.ann.hides.add(w.room)
    w.ann.hides.add(w.other)
    const [toBob, toAnn] = w.connect(w.ann, w.bob)
    expect(toBob.sent[0]).toEqual({ t: 'ghide', rooms: [w.room] })
    await settle()
    toAnn.hear({ t: 'ghide', rooms: [w.other] } as Message)
    expect(w.online(w.bob)).toEqual(['ann', 'bob'])
    expect(toAnn.strikes).toBe(0)
  })

  test('unknown fields are ignored and a malformed list is refused', async () => {
    const w = world()
    const [, toAnn] = w.connect(w.ann, w.bob)
    await settle()
    toAnn.hear({ t: 'ghide', rooms: [w.room], until: 5, why: 'later' } as unknown as Message)
    expect(w.online(w.bob)).toEqual(['bob'])
    expect(toAnn.strikes).toBe(0)
    toAnn.hear({ t: 'ghide', rooms: 'all' } as unknown as Message)
    toAnn.hear({ t: 'ghide', rooms: ['not a room'] } as unknown as Message)
    expect(toAnn.strikes).toBe(2)
    expect(w.online(w.bob)).toEqual(['bob'])
  })

  test('a member who leaves is forgotten with what they said', async () => {
    const w = world()
    w.bob.hides.add(w.room)
    const [toBob] = w.connect(w.ann, w.bob)
    await settle()
    toBob.close()
    w.bob.hides.clear()
    w.connect(w.ann, w.bob)
    await settle()
    expect(w.online(w.ann)).toEqual(['ann', 'bob'])
  })
})
