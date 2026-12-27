import words from './code_words.json'

// Four words shorter than twelve characters in total can have at most five
// letters each. The other three words and three hyphens take at least six.
const shortWords = new Set(words)
export const invalidCode = "That code doesn't work. Check it or ask for a new one."

export function registrationCode(raw: string): string | null {
  if (raw.length > 1024 || new TextEncoder().encode(raw).length > 1024) return null
  const value = raw.trim().toLowerCase()
  if (value.length > 200 || [...value].some(c => c.charCodeAt(0) < 32)) return null
  if (value.length >= 12) return value
  const parts = value.split('-')
  return parts.length === 4 && parts.every(word => shortWords.has(word)) ? value : null
}
