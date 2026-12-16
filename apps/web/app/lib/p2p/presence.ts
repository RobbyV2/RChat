import { answer, core, type PresenceCore } from './core_load'

// Presence of a room's members by gossip over its links (kept in the P2P module): who was online, as heard through any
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

// A member's own word that it is online: `n`, a number of its own that only grows (its clock),
// signed with its device `dk`. A claim is heard once per `n`, so passing an old one on again
// keeps nobody online.
export interface Proof {
  n: number
  dk: string
  sig: string
}

// An entry with the proof it rests on.
export type Signed = [ik: string, age: number, hops: number, n: number, dk: string, sig: string]

// What a claim signs.
export const PRESENCE_TAG = 'rchat-p2p-presence1\0'
export const presenceBody = (room: string, ik: string, n: number) => ({ room, ik, n })

export class Presence {
  private c: PresenceCore
  // The module names links by number.
  private ids = new WeakMap<object, number>()
  private links = 0

  // `step`: how much longer a claim heard through one more hop lasts (a refresh waits for a
  // frame at every hop).
  constructor(me: string, ttl: number, max: number, step = 0) {
    this.c = new (core().Presence)(me, ttl, max, step)
  }

  private link(link: object) {
    let n = this.ids.get(link)
    if (n === undefined) this.ids.set(link, (n = ++this.links))
    return n
  }

  // The members heard of that `pick` takes, for the module.
  private only(pick?: (ik: string) => boolean) {
    return pick ? JSON.stringify(answer<string[]>(this.c.heard()).filter(pick)) : undefined
  }

  seen(ik: string, at: number, hops: number) {
    this.c.seen(ik, at, hops)
  }

  // Whether a claim of `ik` numbered `n` would be news: worth checking its proof.
  newer(ik: string, n: number) {
    return this.c.newer(ik, n)
  }

  // A claim with its proof, checked by the caller: heard when its `n` is newer than the one held.
  // Whether it was.
  proven(ik: string, at: number, hops: number, proof: Proof) {
    return this.c.proven(ik, at, hops, proof.n, proof.dk, proof.sig)
  }

  // Members heard of within the ttl.
  online(now: number): Set<string> {
    return new Set(answer<string[]>(this.c.online(now)))
  }

  // Drops what is too old; whether anything went.
  prune(now: number) {
    return this.c.prune(now)
  }

  forget(link: object) {
    const n = this.ids.get(link)
    if (n !== undefined) this.c.forget(n)
    this.ids.delete(link)
  }

  // The next frame for `link`: our own entry (unless `self` is false: we appear offline), then
  // entries we know fresher than the link last got them from us, the stalest there first
  // (members it never got first); `only`: whom the link may hear of.
  frame(link: object, now: number, self = true, only?: (ik: string) => boolean): Entry[] {
    return answer(this.c.frame(this.link(link), now, self, this.only(only)))
  }

  // `frame` for a link that checks proofs: our own claim `self` (null: we appear offline), then
  // only what we hold a proof of.
  signedFrame(
    link: object,
    now: number,
    self: Proof | null,
    only?: (ik: string) => boolean
  ): Signed[] {
    const mine = self ? JSON.stringify([self.n, self.dk, self.sig]) : undefined
    return answer(this.c.signedFrame(this.link(link), now, mine, this.only(only)))
  }

  // A frame from a neighbour: whether anything new was heard (worth relaying at once).
  take(entries: readonly Entry[], now: number, ok?: (ik: string) => boolean): boolean {
    const allowed = ok ? JSON.stringify(entries.map(e => e[0]).filter(ok)) : undefined
    return this.c.take(JSON.stringify(entries), now, allowed)
  }

  // A frame of claims whose proofs the caller checked (`ok`): whether anything new was heard.
  takeSigned(entries: readonly Signed[], now: number, ok: (entry: Signed) => boolean): boolean {
    let fresh = false
    for (const entry of entries) {
      const text = JSON.stringify(entry)
      const at = this.c.signedNews(text, now)
      if (at === undefined || !ok(entry)) continue
      if (this.c.takeProven(text, at)) fresh = true
    }
    return fresh
  }
}
