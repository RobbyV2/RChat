// Project signed follow deliveries in a receiving room. The evaluator supplies the room state
// at each writer's position and its own admission, revocation, and causal-order checks.
import type { ContentEv } from './acl/visibility'
import type { SourceSubscription } from './follow_records'
import { editsOriginal } from './follow_proof'

export interface FollowLabel {
  id: string
  room: string
  channel: string
  serverName: string
  channelName: string
  original: string
  author: string
  name: string
  deliveredBy: string
  published: number
  mark: string
  edit?: string
}

interface Rights {
  subscription: (e: ContentEv) => SourceSubscription | null
  delivers: (e: ContentEv) => boolean
  sound: (e: ContentEv) => boolean
  before: (a: ContentEv, b: ContentEv) => boolean
}

const originalOf = (e: ContentEv) =>
  e.copy?.original ??
  e.followEdit?.original ??
  (e.t === 'fgone' && typeof e.c?.src === 'string' ? e.c.src : null)

export function followFrontier(events: ContentEv[], before: Rights['before'], first: boolean) {
  const out: ContentEv[] = []
  for (const next of events) {
    if (out.some(prev => (first ? before(prev, next) : before(next, prev)))) continue
    for (let i = out.length - 1; i >= 0; i--)
      if (first ? before(next, out[i]) : before(out[i], next)) out.splice(i, 1)
    out.push(next)
  }
  // Concurrent deliveries have no causal order. Their signed ids give every reader the same row.
  return out.reduce<ContentEv | undefined>(
    (p, v) => (!p || (first ? v.id < p.id : v.id > p.id) ? v : p),
    undefined
  )
}

export class FollowCopies {
  private slots = new Map<string, ContentEv[]>()

  add(e: ContentEv) {
    if (typeof e.c?.ch !== 'string') return
    const original = originalOf(e)
    if (!original) return
    const key = e.c.ch + '|' + original
    const entries = this.slots.get(key)
    if (entries) entries.push(e)
    else this.slots.set(key, [e])
  }

  remove(e: ContentEv) {
    if (typeof e.c?.ch !== 'string') return
    const original = originalOf(e)
    if (!original) return
    const key = e.c.ch + '|' + original
    const kept = (this.slots.get(key) ?? []).filter(x => x.id !== e.id)
    if (kept.length) this.slots.set(key, kept)
    else this.slots.delete(key)
  }

  label(row: ContentEv, rights: Rights): FollowLabel | null {
    const copy = row.copy
    if (!copy || typeof row.c?.ch !== 'string') return null
    const group = this.slots.get(row.c.ch + '|' + copy.original)
    if (!group) return null
    const valid = (e: ContentEv) => {
      const fol = rights.subscription(e)
      return (
        e.copy && rights.sound(e) && fol && fol.src === e.copy.room && fol.sch === e.copy.channel
      )
    }
    const live = (e: ContentEv) =>
      !group.some(
        g =>
          g.t === 'fgone' &&
          g.c?.f === e.c?.f &&
          (g.c?.why === 'deleted' || g.c?.why === 'unpublished') &&
          rights.delivers(g) &&
          rights.sound(g) &&
          (g.c.why === 'deleted' || g.c.mark === undefined || g.c.mark === e.copy?.mark)
      )
    const winner = followFrontier(
      group.filter(e => valid(e) && live(e)),
      rights.before,
      true
    )
    if (winner?.id !== row.id) return null
    const fol = rights.subscription(row)
    if (!fol) return null
    const edits = group.filter(
      e =>
        e.followEdit &&
        rights.subscription(e)?.id === fol.id &&
        rights.sound(e) &&
        editsOriginal(copy, e.followEdit)
    )
    const sequence = new Map<string, number>()
    for (const e of edits) {
      const claim = e.followEdit!
      sequence.set(claim.device, Math.max(claim.seq, sequence.get(claim.device) ?? 0))
    }
    // A relay can receive the author's older edit after its newer one.
    const edit = followFrontier(
      edits.filter(e => e.followEdit!.seq === sequence.get(e.followEdit!.device)),
      rights.before,
      false
    )
    return {
      id: fol.id,
      room: fol.src,
      channel: fol.sch,
      serverName: fol.rn,
      channelName: fol.cn,
      original: copy.original,
      author: copy.author,
      name: copy.name,
      deliveredBy: row.a,
      published: copy.published,
      mark: copy.mark,
      ...(edit ? { edit: edit.id } : {}),
    }
  }
}
