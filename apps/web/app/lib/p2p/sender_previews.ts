import { isRecord } from '../bytes'
import { previewUrls } from '../embed_links'
import { LIMITS } from './content'

// A link preview its sender built and put into the message: readers never ask anyone for it.
// The link names the host; the site name, title and description are the sender's claims.
export interface SenderPreview {
  url: string
  site?: string
  title?: string
  desc?: string
  // A small JPEG (b64u), with the size the page's picture had.
  thumb?: string
  w?: number
  h?: number
}

export const PREVIEWS_MAX = 3
export const PREVIEW_CAPS = { site: 200, title: 300, desc: 600 } as const
const URL_MAX = 2000
const SIDE_MAX = 8192
// A thumbnail travels as b64u; whether it is a picture is checked where it is shown.
const THUMB_CHARS = Math.ceil((LIMITS.thumb * 4) / 3)

const text = (raw: unknown, max: number) => {
  if (typeof raw !== 'string') return undefined
  const cut = [...raw.trim()].slice(0, max).join('')
  return cut === '' ? undefined : cut
}

const side = (raw: unknown) =>
  typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 1 && raw <= SIDE_MAX
    ? raw
    : undefined

const http = (raw: unknown): raw is string => {
  if (typeof raw !== 'string' || raw.length > URL_MAX) return false
  try {
    const { protocol } = new URL(raw)
    return protocol === 'http:' || protocol === 'https:'
  } catch {
    return false
  }
}

const card = (raw: unknown): SenderPreview | null => {
  if (!isRecord(raw) || !http(raw.url)) return null
  const out: SenderPreview = { url: raw.url }
  const site = text(raw.site, PREVIEW_CAPS.site)
  const title = text(raw.title, PREVIEW_CAPS.title)
  const desc = text(raw.desc, PREVIEW_CAPS.desc)
  if (site !== undefined) out.site = site
  if (title !== undefined) out.title = title
  if (desc !== undefined) out.desc = desc
  if (typeof raw.thumb === 'string' && raw.thumb !== '' && raw.thumb.length <= THUMB_CHARS) {
    out.thumb = raw.thumb
    const w = side(raw.w)
    const h = side(raw.h)
    if (w !== undefined && h !== undefined) Object.assign(out, { w, h })
  }
  return out.title === undefined && out.desc === undefined && out.thumb === undefined ? null : out
}

// The previews a message carries (`prev`), as far as they can be read: at most three, one per
// link, each with something to show. Anything else in the field is left out.
export const parsePreviews = (raw: unknown): SenderPreview[] => {
  if (!Array.isArray(raw)) return []
  const out: SenderPreview[] = []
  for (const item of raw) {
    const c = card(item)
    if (c && !out.some(o => o.url === c.url)) out.push(c)
    if (out.length === PREVIEWS_MAX) break
  }
  return out
}

// The carried previews that show under `body`: those of links the text has in the open, in the
// text's order. A preview of a link the text lacks, or has only inside a spoiler, never shows.
export const shownPreviews = (body: string, raw: unknown): SenderPreview[] => {
  const cards = parsePreviews(raw)
  if (!cards.length) return cards
  return previewUrls(body, PREVIEWS_MAX).flatMap(url => cards.filter(c => c.url === url))
}

// The field as a message carries it; nothing for no previews.
export const prevField = (cards: readonly SenderPreview[]) =>
  cards.length ? { prev: cards.slice(0, PREVIEWS_MAX).map(c => ({ ...c })) } : {}
