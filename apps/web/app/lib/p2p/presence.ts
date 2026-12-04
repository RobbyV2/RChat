// Presence of a room's members by gossip over its links: who was online, as heard through any
// number of hops, kept for `ttl` and a `step` more per hop (a refresh waits for a frame at every
// hop, so a member far away shows online that much longer after it left). An entry is a claim, as one hop's report is: [ik, age, hops],
// the age at the sender (so clocks needn't agree) and how many members passed it on. Each link
// gets the sender's own entry, then entries newer than what it last got on that link, then the
// rest in turn from where its last frame stopped, at most `max` a frame: every entry reaches every
// neighbour within (known / max) frames, and a change goes on at the next frame (relayed at once
// when it arrives). Claims travel at most HOPS_MAX hops.

export const HOPS_MAX = 8
// Entries a frame carries: twice what a one-hop report names, so a room of 1,000 online members
// stays fresh with about 7 links each.
export const PRESENCE_MAX = 128

export type Entry = [ik: string, age: number, hops: number]

// FNV-1a of a link's number and a member: an order of the members of its own.
const spread = (salt: number, ik: string) => {
  let h = (0x811c9dc5 ^ salt) >>> 0
  for (let i = 0; i < ik.length; i += 1) h = Math.imul(h ^ ik.charCodeAt(i), 0x01000193)
  return h >>> 0
}

interface Heard {
  at: number
  hops: number
}

export class Presence {
  private heard = new Map<string, Heard>()
  // Per link: the time of each entry it got from us last, and its own order of the members (so
  // the links of one member refresh each entry at different times).
  private sent = new WeakMap<object, Map<string, number>>()
  private order = new WeakMap<object, number>()
  private links = 0

  // `step`: how much longer a claim heard through one more hop lasts (a refresh waits for a
  // frame at every hop).
  constructor(
    private me: string,
    private ttl: number,
    private max: number,
    private step = 0
  ) {}

  private alive(h: Heard, now: number) {
    return now - h.at <= this.ttl + h.hops * this.step
  }

  seen(ik: string, at: number, hops: number) {
    if (ik === this.me) return
    const h = this.heard.get(ik)
    if (!h || at > h.at || (at === h.at && hops < h.hops)) this.heard.set(ik, { at, hops })
  }

  // Members heard of within the ttl.
  online(now: number): Set<string> {
    const out = new Set<string>()
    for (const [ik, h] of this.heard) if (this.alive(h, now)) out.add(ik)
    return out
  }

  // Drops what is too old; whether anything went.
  prune(now: number) {
    let gone = false
    for (const [ik, h] of this.heard)
      if (!this.alive(h, now)) {
        this.heard.delete(ik)
        gone = true
      }
    return gone
  }

  forget(link: object) {
    this.sent.delete(link)
    this.order.delete(link)
  }

  // The next frame for `link`: our own entry (unless `self` is false: we appear offline), then
  // entries we know fresher than the link last got them from us, the stalest there first
  // (members it never got first); `only`: whom the link may hear of.
  frame(link: object, now: number, self = true, only?: (ik: string) => boolean): Entry[] {
    let sent = this.sent.get(link)
    if (!sent) this.sent.set(link, (sent = new Map()))
    let salt = this.order.get(link)
    if (salt === undefined) this.order.set(link, (salt = ++this.links))
    const out: Entry[] = self ? [[this.me, 0, 0]] : []
    // What the link holds of each from us, oldest first (never sent, then the stalest).
    const gain: [string, Heard, number][] = []
    for (const [ik, h] of this.heard) {
      if (!this.alive(h, now) || h.hops >= HOPS_MAX || (only && !only(ik))) continue
      const last = sent.get(ik) ?? -Infinity
      if (h.at > last) gain.push([ik, h, last])
    }
    const turn = (ik: string) => spread(salt, ik)
    gain.sort((a, b) => (a[2] === b[2] ? turn(a[0]) - turn(b[0]) : a[2] - b[2]))
    for (const [ik, h] of gain) {
      if (out.length >= this.max) break
      out.push([ik, now - h.at, h.hops + 1])
      sent.set(ik, h.at)
    }
    for (const ik of sent.keys()) if (!this.heard.has(ik)) sent.delete(ik)
    return out
  }

  // A frame from a neighbour: whether anything new was heard (worth relaying at once).
  take(entries: readonly Entry[], now: number, ok?: (ik: string) => boolean): boolean {
    let fresh = false
    for (const [ik, age, hops] of entries) {
      if (hops > HOPS_MAX || age > this.ttl + hops * this.step || (ok && !ok(ik))) continue
      const before = this.heard.get(ik)
      this.seen(ik, now - age, hops)
      if (!before && this.heard.has(ik)) fresh = true
    }
    return fresh
  }
}
