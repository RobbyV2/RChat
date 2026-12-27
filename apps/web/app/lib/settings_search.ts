// Search over the rows of a settings page.
import { fold } from './search_text'

export { fold }

export interface SearchRow {
  // The id of the section that shows the row.
  section: string
  // The heading the row sits under.
  group?: string
  id: string
  label: string
  line?: string
  keywords?: string[]
  // The name of the row's setting in the server config.
  env?: string
}

export interface SearchSection {
  id: string
  label: string
  // The section's heading in the navigation, e.g. Your account.
  group?: string
  rows?: SearchRow[]
}

export interface SearchHit {
  row: SearchRow
  // Section, group and label, as the result shows them.
  trail: string[]
}

// Match human spellings like "two-factor", "two factor" and "two_factor".
// Keep a hyphenated query together so "sign-on" doesn't match unrelated
// occurrences of "sign" and "on" scattered across different fields.
const searchable = (text: string) =>
  fold(text)
    .replace(/[\s_\p{Pd}]+/gu, ' ')
    .trim()
const has = (text: string, words: string[]) => words.every(w => text.includes(w))

// A complete label word ("join" in "How people join servers") leads an alias.
// An exact alias in turn beats an incidental fragment ("compose" in "composer").
function matchRank(row: SearchRow, area: string, phrase: string, words: string[]) {
  const label = searchable(row.label)
  if (label === phrase) return 0
  if (` ${label} `.includes(` ${phrase} `)) return 1
  const keywords = (row.keywords ?? []).map(searchable)
  if (keywords.includes(phrase)) return 2
  if (has(label, words)) return 3
  const near = [label, area, searchable(row.group ?? ''), ...keywords].join(' ')
  if (has(near, words)) return 4
  const full = [near, searchable(row.line ?? ''), searchable(row.env ?? '')].join(' ')
  return has(full, words) ? 5 : -1
}

// Count every match before limiting the list. Keep page order within a rank.
export function settingsResults(sections: SearchSection[], query: string, limit = 20) {
  const words = query
    .split(/[\s_]+/)
    .map(searchable)
    .filter(Boolean)
  const phrase = words.join(' ')
  const ranked: SearchHit[][] = [[], [], [], [], [], []]
  let count = 0
  if (words.length === 0) return { hits: [], count }
  for (const section of sections) {
    const area = searchable(`${section.group ?? ''} ${section.label}`)
    for (const row of section.rows ?? []) {
      const rank = matchRank(row, area, phrase, words)
      if (rank < 0) continue
      count++
      if (ranked[rank].length >= limit) continue
      const trail = [section.label, ...(row.group ? [row.group] : []), row.label]
      ranked[rank].push({ row, trail })
    }
  }
  return { hits: ranked.flat().slice(0, limit), count }
}

export const searchRows = (sections: SearchSection[], query: string, limit = 20): SearchHit[] =>
  settingsResults(sections, query, limit).hits
