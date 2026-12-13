import { defineSetting, fieldCodec } from './settings'
import { arr, bool, choice, int, jsonOr, obj } from './schema'
import { loaded, sharedRules } from './perms'
// `||spoilers||` in message markdown. One reader for everything: the message view, every
// preview (replies, forwards, link cards, search, toasts) and the server's link preview fetcher
// read them with the shared rules (`crates/content`). Rules:
// - `||` opens and the next `||` closes; an empty pair (`||||`) and an unclosed `||` are text.
// - Code is never a spoiler marker: fenced and indented code blocks and inline code. Inline code
//   may sit inside a spoiler.
// - `\|` is a literal pipe (markdown escapes), so `\||` is text.
// - A spoiler may span lines, never a blank line or a code block.

export interface SpoilerSpan {
  // Index of the opening `||`.
  start: number
  // Index just after the closing `||`, or the text's end for a spoiler cut off by an excerpt.
  end: number
  closed: boolean
}

export interface SpoilerPart {
  text: string
  spoiler: boolean
}

const spanRows = arr(obj({ start: int(), end: int(), closed: bool }))

// Spoilers of `text`. `cut`: the text is an excerpt, so an unclosed `||` at the end hides the
// rest (the spoiler went on past the cut). The reader is the shared one (`crates/content`).
export const spoilerSpans = (text: string, cut = false): SpoilerSpan[] =>
  loaded() && text.includes('||')
    ? jsonOr(sharedRules().content_spoiler_spans(text, cut), spanRows, [])
    : []

// `text` split into spoiler and plain parts, markers removed.
export const spoilerParts = (text: string, cut = false): SpoilerPart[] => {
  const out: SpoilerPart[] = []
  let at = 0
  const push = (part: string, spoiler: boolean) => {
    if (part) out.push({ text: part, spoiler })
  }
  for (const { start, end, closed } of spoilerSpans(text, cut)) {
    push(text.slice(at, start), false)
    push(text.slice(start + 2, closed ? end - 2 : end), true)
    at = end
  }
  push(text.slice(at), false)
  return out
}

// Whether [from, to) touches a spoiler, markers included.
export const overlapsSpoiler = (spans: SpoilerSpan[], from: number, to: number) =>
  spans.some(s => from < s.end && to > s.start)

// Spoilers replaced by `hide(inner)`, everything else as it was.
export const replaceSpoilers = (text: string, hide: (inner: string) => string, cut = false) =>
  spoilerParts(text, cut)
    .map(p => (p.spoiler ? hide(p.text) : p.text))
    .join('')

// For the markdown renderer: the paired markers become `<` OPEN `|` and `<` CLOSE `|`. The pipes
// and `<` are punctuation like `||`, so emphasis reads the same; `<` ends a bare link
// (`||https://x||` must not take the marker into the link) and starts no tag before a
// private-use character. `hideSpoilers` (`spoiler_tree.ts`) reads them in the parsed tree.
export const OPEN = '<\uE000|'
export const CLOSE = '<\uE001|'

// Marker characters typed in the text become U+FFFD (the same length), so they mark nothing.
export const typedMarks = (text: string) => text.replace(/[\uE000\uE001]/g, '\uFFFD')

export const markSpoilers = (raw: string) => {
  const text = typedMarks(raw)
  const spans = spoilerSpans(text)
  if (!spans.length) return text
  let out = ''
  let at = 0
  for (const { start, end } of spans) {
    out += `${text.slice(at, start)}${OPEN}${text.slice(start + 2, end - 2)}${CLOSE}`
    at = end
  }
  return out + text.slice(at)
}

// Settings > Chat > Show spoilers, per account in this browser
// (`rchat_spoilers:{username|guest}`). Reveals are per message view and never stored.
export type ShowSpoilers = 'click' | 'always'

export const spoilersKey = (username: string | null) => `rchat_spoilers:${username ?? 'guest'}`

export const isShowSpoilers = (x: unknown): x is ShowSpoilers => x === 'click' || x === 'always'

const spoilersCodec = fieldCodec<ShowSpoilers>('show', choice('click', 'always'), 'click')
export const parseSpoilers = spoilersCodec.decode
export const spoilersValue = spoilersCodec.encode

export const spoilersSetting = defineSetting<ShowSpoilers, [string | null]>({
  scope: 'account',
  key: spoilersKey,
  ...spoilersCodec,
})
