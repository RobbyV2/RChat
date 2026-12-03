// Search in encrypted DMs runs on this device only. With search on here, the opened text of
// encrypted messages joins the palette's index, in memory and never saved, and the DM's search
// panel looks there instead of asking the server.
import { matches, words, type QueryCut } from '../local_search'
import type { IndexDoc } from '../palette_index'
import { sealedTextOf } from '../slices/e2ee'
import type { RChatState } from '../store_types'
import type { Message } from '../types'
import { localOf } from './dm_mode'
import { narrowed, narrows, type Narrowing } from '../search_query'
import { mentionsUser } from '../mentions'

export const SEALED_HITS = 100

export const SEARCH_OFF =
  'Encrypted messages are searched only on this device. Turn on "Search encrypted messages" in Settings.'
export const INDEX_OFF =
  'Encrypted messages are searched in the palette index. Turn it on in Settings.'
export const SEALED_NOTE = 'Searches messages opened on this device'

// What encrypted message `m` gives the index: its opened text while search is on here.
export const sealedSearchText = (s: RChatState, m: Message): string | null =>
  m.e2ee && s.e2ee.prefs.search ? sealedTextOf(s, m) : null

// Whether DM `dm` is searched on this device only: it has had encrypted messages.
export const sealedDm = (s: RChatState, dm: number) =>
  localOf(s.e2ee.modes, dm).ever || (s.messages[`d${dm}`] ?? []).some(m => !!m.e2ee)

export interface LocalFilters {
  q: string
  from: string
  hasFile: boolean
  beforeTs: number | null
  afterTs: number | null
  narrow?: Narrowing
}

const authorIs = (d: IndexDoc, name: string) =>
  d.author.toLowerCase() === name || d.name.toLowerCase().startsWith(name)

// The messages of DM `dm` among `docs` that match, newest first: every query word in the text,
// the author by username or a name it starts with, within the dates (seconds, both open), and
// with a file when asked, and through the search operators (`message` gives the loaded message
// by id). `cut` is how words are cut and matched.
export const dmHits = (
  docs: readonly IndexDoc[],
  dm: number,
  f: LocalFilters,
  message: (id: number) => Message | undefined,
  cut: QueryCut
): IndexDoc[] => {
  const query = words(f.q, cut)
  const from = f.from.trim().replace(/^@/, '').toLowerCase()
  const narrow = narrowed(f.narrow) ? f.narrow : undefined
  if (!query.length && !from && !f.hasFile && !narrow && f.beforeTs === null && f.afterTs === null)
    return []
  const passes = (d: IndexDoc, id: number) => {
    if (!f.hasFile && !narrow && !f.narrow?.phrases.length) return true
    const m = message(id)
    if (f.hasFile && !m?.media) return false
    return (
      !f.narrow ||
      narrows(f.narrow, {
        text: d.text,
        by: name => authorIs(d, name),
        mentions: name => mentionsUser(d.text, name),
        mimes: m?.media ? [m.media.mime ?? ''] : [],
        pinned: !!m?.pinned_at,
        poll: !!m?.poll,
      })
    )
  }
  return docs
    .filter(
      d =>
        d.kind === 'message' &&
        d.dm === dm &&
        d.msg !== null &&
        (!from || authorIs(d, from)) &&
        (f.beforeTs === null || d.at < f.beforeTs) &&
        (f.afterTs === null || d.at > f.afterTs) &&
        matches(d.text, query, cut) &&
        passes(d, d.msg)
    )
    .sort((a, b) => b.at - a.at || (b.msg ?? 0) - (a.msg ?? 0))
    .slice(0, SEALED_HITS)
}
