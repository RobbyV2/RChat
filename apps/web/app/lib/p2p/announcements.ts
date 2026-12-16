import { jsonText } from './canonical'
import { answer, core } from './core_load'
import { registerRead } from './register_read'
import type { ContentEv } from './acl/visibility'

type Fields = Record<string, unknown>

export interface AnnouncementChange {
  on?: boolean
  auto?: boolean
}

export interface Publication {
  automatic?: string
  publishedAt: number | null
  event?: string
}

export function validAnnouncement(c: Fields) {
  return registerRead('announce', c).valid
}

export function announcementContent(
  old: Fields | undefined,
  ch: string,
  change: AnnouncementChange
): Fields {
  const before = old === undefined ? undefined : jsonText(old)
  return answer(core().announcementContent(before, ch, JSON.stringify(change)))
}

const later = (a: ContentEv, b: ContentEv) => a.ts > b.ts || (a.ts === b.ts && a.id > b.id)

// Device sequence and a strictly later ACL frontier order signed changes. Simultaneous changes
// use the timestamp and id after removing changes superseded by another valid one.
export function publicationOf(
  original: ContentEv,
  marks: Iterable<ContentEv>,
  auto: boolean,
  after: (before: ContentEv, later: ContentEv) => boolean,
  allowed: (mark: ContentEv) => boolean
): Publication | null {
  const ch = original.c?.ch
  if (original.t !== 'msg' || typeof ch !== 'string' || original.c?.thread) return null
  const valid = new Map<string, ContentEv>()
  const devices = new Map<string, ContentEv>()
  for (const mark of marks) {
    if (
      mark.t !== 'publish' ||
      mark.c?.ch !== ch ||
      mark.c.target !== original.id ||
      typeof mark.c.on !== 'boolean' ||
      !after(original, mark) ||
      !allowed(mark)
    )
      continue
    valid.set(mark.id, mark)
    const previous = devices.get(mark.dev)
    if (!previous || previous.seq < mark.seq) devices.set(mark.dev, mark)
  }

  // A device names the decision it saw before signing, even across another device's clock
  // or an unchanged ACL frontier. A reference counts only for this same authorized target.
  const observed = new Map<string, number>()
  for (const mark of valid.values()) {
    const prior = typeof mark.c?.after === 'string' ? valid.get(mark.c.after) : undefined
    if (prior && (prior.dev !== mark.dev || prior.seq < mark.seq)) {
      observed.set(prior.dev, Math.max(observed.get(prior.dev) ?? -1, prior.seq))
    }
  }
  const latest: ContentEv[] = []
  const before = (a: ContentEv, b: ContentEv) => after(a, b) && !after(b, a)
  for (const mark of devices.values()) {
    if (mark.seq <= (observed.get(mark.dev) ?? -1) || latest.some(other => before(mark, other)))
      continue
    for (let i = latest.length - 1; i >= 0; i--) {
      if (before(latest[i], mark)) latest.splice(i, 1)
    }
    latest.push(mark)
  }
  const winner = latest.reduce<ContentEv | null>((a, b) => (!a || later(b, a) ? b : a), null)
  if (!winner) return auto ? { publishedAt: original.ts } : null
  return { publishedAt: winner.c?.on === true ? winner.ts : null, event: winner.id }
}
