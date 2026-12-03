import { LOCAL, type Local } from './p2p/limits'

// Words of local search, shared by every search that runs on this device: lowercase NFKD without
// marks, runs of letters and digits, each cut to `word` characters and `words` at most. A query
// word of `exact` characters or fewer matches only itself, a longer one any word it starts.
export type SearchCut = Pick<Local['search'], 'word' | 'words'>
export type QueryCut = Pick<Local['search'], 'word' | 'words' | 'exact'>

export const words = (text: string, cut: SearchCut = LOCAL.search): string[] => {
  const norm = text
    .normalize('NFKD')
    .replace(/\p{M}+/gu, '')
    .toLowerCase()
  const out = new Set<string>()
  for (const w of norm.split(/[^\p{L}\p{N}]+/u)) {
    if (!w) continue
    out.add(Array.from(w).slice(0, cut.word).join(''))
    if (out.size >= cut.words) break
  }
  return [...out]
}

export const wordMatches = (w: string, q: string, exact: number) =>
  q.length <= exact ? w === q : w.startsWith(q)

// Whether every query word matches a word of `text`.
export const matches = (text: string, query: readonly string[], lim: QueryCut = LOCAL.search) => {
  if (!query.length) return true
  const have = words(text, lim)
  return query.every(q => have.some(w => wordMatches(w, q, lim.exact)))
}
