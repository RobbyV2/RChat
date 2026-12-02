import { ops } from './api/gen'
import { blobOf, operation, previewUrlOf, sendTo } from './asks'
import type { AccountSession } from './client/session'
import { PREVIEW_CAPS, PREVIEWS_MAX, type SenderPreview } from './p2p/sender_previews'
import { jsonObject, jsonOr } from './schema'
import { defineSetting } from './settings'

// Link previews for messages the instance never sees (P2P rooms and P2P DMs). The sender's app
// asks the sender's own instance for them and puts them into the message; readers ask nobody.
// The instance learns the link, so the account chooses whether that ever happens: never, only
// when "Add preview" is pressed, or for every link sent.
export type PreviewMode = 'off' | 'ask' | 'always'

export const DEFAULT_PREVIEW_MODE: PreviewMode = 'ask'

export const PREVIEW_MODES: readonly { value: PreviewMode; label: string }[] = [
  { value: 'off', label: 'Off' },
  { value: 'ask', label: 'Ask' },
  { value: 'always', label: 'Always' },
]

export const previewModeKey = (username: string) => `rchat_link_previews:${username}`

export function parsePreviewMode(raw: string | null): PreviewMode {
  let data: unknown
  try {
    data = jsonOr(raw, jsonObject, null)
  } catch {
    return DEFAULT_PREVIEW_MODE
  }
  if (typeof data !== 'object' || data === null) return DEFAULT_PREVIEW_MODE
  const { v, mode } = data as Record<string, unknown>
  return v === 1 && (mode === 'off' || mode === 'ask' || mode === 'always')
    ? mode
    : DEFAULT_PREVIEW_MODE
}

export const previewModeValue = (mode: PreviewMode) => JSON.stringify({ v: 1, mode })

export const previewModeSetting = defineSetting<PreviewMode, [string]>({
  scope: 'account',
  key: previewModeKey,
  decode: parsePreviewMode,
  encode: previewModeValue,
})

// What the chip above a draft offers; null with no link to preview, or no previews here.
export interface PreviewsState {
  chip: 'add' | 'remove' | null
  busy: boolean
}

export const NO_PREVIEWS: PreviewsState = { chip: null, busy: false }

// What a draft holds about its previews: the links they were made for (newline-joined), the
// cards, and whether its writer took them off.
export interface DraftPreviews {
  links: string
  cards: readonly SenderPreview[]
  off: boolean
  busy: boolean
}

// The previews held with each draft of one owner's composers, by draft key.
export const draftPreviews = () => {
  let map: Record<string, DraftPreviews | undefined> = {}
  const subs = new Set<() => void>()
  return {
    get: (key: string | null) => (key === null ? undefined : map[key]),
    set: (key: string, held: DraftPreviews | undefined) => {
      map = { ...map, [key]: held }
      for (const changed of subs) changed()
    },
    subscribe: (changed: () => void) => {
      subs.add(changed)
      return () => {
        subs.delete(changed)
      }
    },
  }
}

export type HeldPreviews = ReturnType<typeof draftPreviews>

// What the chip of a draft with `links` offers where previews are built on request.
export const senderChip = (
  mode: PreviewMode,
  allowed: boolean,
  links: string,
  held: DraftPreviews | undefined
): PreviewsState => {
  if (!allowed || mode === 'off' || links === '') return NO_PREVIEWS
  const mine = held && held.links === links ? held : undefined
  if (mine?.busy) return { chip: 'add', busy: true }
  const on = mine ? !mine.off && mine.cards.length > 0 : false
  return { chip: on || (mode === 'always' && !mine?.off) ? 'remove' : 'add', busy: false }
}

// The instance serves a preview's picture only under this path, with the key it made.
const IMAGE = /^\/api(?:\/v1)?(\/link_previews\/image\?k=[A-Za-z0-9._-]{1,6000})$/

export const previewImagePath = (image: string | null | undefined) =>
  typeof image === 'string' ? (IMAGE.exec(image)?.[1] ?? null) : null

export interface CardPicture {
  thumb?: string
  w?: number
  h?: number
}

const cut = (text: string | null | undefined, max: number) => {
  const kept = [...(text ?? '').trim()].slice(0, max).join('')
  return kept === '' ? undefined : kept
}

// Asks the account's instance for the previews of `urls` and makes each picture a thumbnail
// small enough to travel in a message (`picture`). Links without a preview are left out.
export async function buildPreviews(
  account: AccountSession,
  urls: readonly string[],
  picture: (image: Blob) => Promise<CardPicture>,
  signal?: AbortSignal
): Promise<SenderPreview[]> {
  if (!urls.length) return []
  const found = await sendTo(
    account,
    operation(ops.link_previews, { body: { urls: urls.slice(0, PREVIEWS_MAX) }, signal })
  )
  const cards = await Promise.all(
    found.slice(0, PREVIEWS_MAX).map(async (p): Promise<SenderPreview | null> => {
      const card: SenderPreview = { url: p.url }
      const site = cut(p.site_name, PREVIEW_CAPS.site)
      const title = cut(p.title, PREVIEW_CAPS.title)
      const desc = cut(p.description, PREVIEW_CAPS.desc)
      if (site !== undefined) card.site = site
      if (title !== undefined) card.title = title
      if (desc !== undefined) card.desc = desc
      const path = previewImagePath(p.image)
      if (path !== null) {
        try {
          const image = await blobOf(account, previewUrlOf(account, path), undefined, signal)
          const { thumb, w, h } = await picture(image)
          if (thumb) Object.assign(card, { thumb }, w && h ? { w, h } : {})
        } catch {
          // The card goes without its picture.
        }
      }
      return card.title === undefined && card.desc === undefined && card.thumb === undefined
        ? null
        : card
    })
  )
  return cards.filter((c): c is SenderPreview => c !== null)
}
