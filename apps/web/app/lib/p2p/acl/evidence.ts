import type { AclEv } from './rules'

// Device evidence among indexed events (E1, E2): events of one device with one seq, or with one
// aprev. Found as events are indexed, so an evaluation reads only the groups of two or more, and
// a device that never forked has none. An admitted event's aprev is its device's latest event in
// its past, so an event above its device's highest seq whose aprev is the device's latest indexed
// event shares neither with an earlier one; from a device's first other event on, its events are
// looked up by seq and by aprev.
export interface EvidenceGroup {
  dev: string
  // Indexed events sharing the key, in index order.
  ix: number[]
}

type Slot = number | EvidenceGroup

export class Evidence {
  readonly groups: EvidenceGroup[] = []
  private top = new Map<string, { seq: number; last: number }>()
  private keyed = new Map<string, { seq: Map<number, Slot>; prev: Map<string, Slot> }>()

  // Event `i`, after `own` (its device's indexed events, `i` among them) took it.
  add(i: number, e: AclEv, own: readonly number[], evs: readonly AclEv[], ids: readonly string[]) {
    const t = this.top.get(e.dev)
    if (!t) {
      this.top.set(e.dev, { seq: e.seq, last: i })
      return
    }
    const clean = e.seq > t.seq && (e.aprev ?? '') === ids[t.last]
    t.seq = Math.max(t.seq, e.seq)
    t.last = i
    let k = this.keyed.get(e.dev)
    if (!k) {
      if (clean) return
      k = { seq: new Map(), prev: new Map() }
      for (const j of own) {
        if (j === i) continue
        k.seq.set(evs[j].seq, j)
        k.prev.set(evs[j].aprev ?? '', j)
      }
      this.keyed.set(e.dev, k)
    }
    this.put(k.seq, e.seq, e.dev, i)
    this.put(k.prev, e.aprev ?? '', e.dev, i)
  }

  private put<K>(m: Map<K, Slot>, key: K, dev: string, i: number) {
    const s = m.get(key)
    if (s === undefined) m.set(key, i)
    else if (typeof s === 'number') {
      const g = { dev, ix: [s, i] }
      m.set(key, g)
      this.groups.push(g)
    } else s.ix.push(i)
  }
}
