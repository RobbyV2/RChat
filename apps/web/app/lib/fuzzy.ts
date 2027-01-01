// A small fuzzy matcher for the command palette. Every word of the query must appear in the text,
// in order of its letters (not necessarily together). Matches at the start of the text or of a
// word, and letters that follow each other, score higher. `hits` are the matched indexes.

export interface FuzzyHit {
  score: number
  hits: number[]
}

const isBoundary = (text: string, i: number) => {
  if (i === 0) return true
  const prev = text[i - 1]
  return /[\s#@/_\-.:>(·]/.test(prev) || (/[a-z]/.test(prev) && /[A-Z]/.test(text[i]))
}

const word = (
  q: string,
  text: string,
  lower: string,
  hits?: number[],
  preferStarts = true
): number | null => {
  const at = lower.indexOf(q)
  if (at !== -1) {
    let start = at
    // Prefer an occurrence at a word start, when there is one.
    for (let i = at; i !== -1; i = lower.indexOf(q, i + 1)) {
      if (isBoundary(text, i)) {
        start = i
        break
      }
    }
    if (hits) for (let k = 0; k < q.length; k++) hits.push(start + k)
    return (
      q.length * 4 + (start === 0 ? 30 : isBoundary(text, start) ? 18 : 6) - Math.min(start, 20) / 4
    )
  }
  const offset = hits?.length ?? 0
  let skipped = false
  let prev: number | undefined
  let score = 0
  let from = 0
  for (const ch of q) {
    let found = lower.indexOf(ch, from)
    if (found === -1) {
      // A preferred word start can leave too few letters. Retry this word at the earliest hits.
      if (!skipped) return null
      if (hits) hits.length = offset
      return word(q, text, lower, hits, false)
    }
    if (preferStarts && (prev === undefined || found !== from) && !isBoundary(text, found)) {
      for (let i = lower.indexOf(ch, found + 1); i !== -1; i = lower.indexOf(ch, i + 1)) {
        if (isBoundary(text, i)) {
          skipped = true
          found = i
          break
        }
      }
    }
    score += 1
    if (prev !== undefined && found === prev + 1) score += 3
    if (isBoundary(text, found)) score += 5
    if (prev !== undefined) score -= Math.min(found - prev - 1, 10) * 0.2
    hits?.push(found)
    if (ch.length === 2) hits?.push(found + 1)
    from = found + ch.length
    prev = from - 1
  }
  return score
}

// Prepare the query once per list. Only titles need highlight positions.
export const fuzzyMatcher = (query: string) => {
  const words = query.toLowerCase().split(/\s+/)
  const phrase = words.join(' ')
  const terms = words.filter(Boolean)
  const exact = phrase.trim()
  const score = (text: string, hits?: number[]) => {
    if (!terms.length) return 0
    const lower = text.toLowerCase()
    let total = 0
    for (const w of terms) {
      const value = word(w, text, lower, hits)
      if (value === null) return null
      total += value
    }
    if (lower === exact) total += 40
    // Shorter texts win ties.
    return total - Math.min(text.length, 200) / 40
  }
  const match = (text: string): FuzzyHit | null => {
    const hits: number[] = []
    const value = score(text, hits)
    if (value === null) return null
    return {
      score: value,
      hits: terms.length > 1 ? [...new Set(hits)].sort((a, b) => a - b) : hits,
    }
  }
  return { words, phrase, match, score }
}

export const fuzzy = (query: string, text: string) => fuzzyMatcher(query).match(text)

// `text` split into runs that matched and runs that did not, for highlighting.
export const fuzzyParts = (text: string, hits: number[]) => {
  const set = new Set(hits)
  const out: { text: string; hit: boolean }[] = []
  for (let i = 0; i < text.length; i++) {
    const hit = set.has(i)
    const last = out[out.length - 1]
    if (last && last.hit === hit) last.text += text[i]
    else out.push({ text: text[i], hit })
  }
  return out
}
