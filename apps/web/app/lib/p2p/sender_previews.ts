import { isRecord } from '../bytes'
import { previewUrls } from '../embed_links'
import { answer, core } from './core_load'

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
// Keep URL parsing with the host, using the same URL implementation as previewUrls.
const http = (raw: unknown) => {
  if (!isRecord(raw) || typeof raw.url !== 'string' || raw.url.length > 2000) return false
  try {
    const { protocol } = new URL(raw.url)
    return protocol === 'http:' || protocol === 'https:'
  } catch {
    return false
  }
}

function cards(raw: unknown, body?: string): SenderPreview[] {
  if (!Array.isArray(raw) || !raw.length) return []
  const shown = body === undefined ? undefined : JSON.stringify(previewUrls(body, PREVIEWS_MAX))
  return answer<SenderPreview[]>(core().senderPreviews(JSON.stringify(raw.filter(http)), shown))
}

export const parsePreviews = (raw: unknown) => cards(raw)
export const shownPreviews = (body: string, raw: unknown) => cards(raw, body)

// The field as a message carries it; nothing for no previews.
export const prevField = (cards: readonly SenderPreview[]) =>
  cards.length ? { prev: cards.slice(0, PREVIEWS_MAX).map(c => ({ ...c })) } : {}
