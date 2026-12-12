// Search over the rows of a settings page. No imports, so any page can use it.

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
  rows?: SearchRow[]
}

export interface SearchHit {
  row: SearchRow
  // Section, group and label, as the result shows them.
  trail: string[]
}

// Lowercase, without accents.
export const fold = (text: string) => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()

const has = (text: string, words: string[]) => words.every(w => text.includes(w))

// Count every match before limiting the list. The label leads, then the section, group
// or keyword, then the description or config name. Keep page order within a rank.
export function settingsResults(sections: SearchSection[], query: string, limit = 20) {
  const words = fold(query)
    .split(/[\s_]+/)
    .filter(Boolean)
  const ranked: SearchHit[][] = [[], [], []]
  let count = 0
  if (words.length === 0) return { hits: [], count }
  for (const section of sections) {
    const area = fold(section.label)
    for (const row of section.rows ?? []) {
      const label = fold(row.label)
      const near = [label, area, fold(row.group ?? ''), ...(row.keywords ?? []).map(fold)].join(' ')
      const rank = has(label, words) ? 0 : has(near, words) ? 1 : 2
      if (rank === 2) {
        const env = fold(row.env ?? '').replaceAll('_', ' ')
        if (!has([near, fold(row.line ?? ''), env].join(' '), words)) continue
      }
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
