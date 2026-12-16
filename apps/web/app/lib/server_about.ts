import { parsePic, picWire, type P2pPic } from './p2p/pictures'
import {
  nextPreview,
  parseLayout,
  publicLayout,
  sameLayout,
  savedPreview,
  type PreviewEdit,
  type PreviewLayout,
  type SavedPreview,
} from './server_browser/preview'
import { isRecord } from './bytes'
import type { IconKind } from './api/gen'
import { charCount, charsLeft, cleanBio } from './rules'

// A server's about: a short description and the look of its icon. Hosted servers keep them in
// `description` and `icon_kind`; P2P servers in the `about` register ({text, icon, pic}).

export const ABOUT_MAX = 300

const ABOUT_WARN = 30

export type ServerIconKind = IconKind

export const ICON_KINDS: readonly { kind: ServerIconKind; label: string }[] = [
  { kind: 'letter', label: 'Letter' },
  { kind: 'identicon', label: 'Pattern' },
]

export interface ServerAbout {
  text: string | null
  icon: ServerIconKind
  // The uploaded picture of a P2P server, as P2P files. A hosted server's is `icon_image`.
  pic?: P2pPic
  preview?: SavedPreview | null
  // The card has sections for members that this device does not hold yet.
  partial?: true
}

export const NO_ABOUT: ServerAbout = { text: null, icon: 'letter' }

export const iconKind = (x: unknown): ServerIconKind => (x === 'identicon' ? 'identicon' : 'letter')

export const cleanAbout = cleanBio

export const aboutError = (text: string) =>
  charCount(cleanAbout(text)) > ABOUT_MAX
    ? `Description must be at most ${ABOUT_MAX} characters`
    : null

export const aboutAnnouncement = (count: number) => charsLeft(ABOUT_MAX - count, ABOUT_WARN)

const clipped = (text: string, max: number) => Array.from(text).slice(0, max).join('')

// A description as it shows: cleaned, at most `max` characters, nothing when blank.
export const aboutText = (x: unknown, max = ABOUT_MAX): string | null => {
  if (typeof x !== 'string') return null
  const text = clipped(cleanAbout(x), max)
  return text === '' ? null : text
}

export const hostedAbout = (s: { description?: string | null; icon_kind?: string | null }) => ({
  text: aboutText(s.description),
  icon: iconKind(s.icon_kind),
})

// A P2P server's card is in two places. The `about` register, which invitees receive, holds the
// sections an invite shows, and names (`members`) a content event of kind `card`, which only
// members receive, that holds the whole card.
export const CARD_KIND = 'card'

const ID_MAX = 64

// The content event a room's `about` register names for its members.
export const cardRef = (about: unknown): string | null => {
  const preview = isRecord(about) ? about.preview : undefined
  const id = isRecord(preview) ? preview.members : undefined
  return typeof id === 'string' && id.length > 0 && id.length <= ID_MAX ? id : null
}

// A register's content without the event it names: a copy of the room has its own events.
export const withoutCardEvent = (about: Record<string, unknown>): Record<string, unknown> => {
  if (!isRecord(about.preview)) return { ...about }
  const { members: _, ...preview } = about.preview
  return { ...about, preview }
}

const registerPreview = (raw: unknown): SavedPreview | null => {
  if (!isRecord(raw)) return savedPreview(raw)
  const { members: _, ...own } = raw
  const saved = savedPreview(own)
  return saved && { ...saved, layout: publicLayout(saved.layout) }
}

// The content of a `card` event: the whole card, when it extends what the register shows.
const wholeCard = (card: unknown, shown: SavedPreview): SavedPreview | null => {
  if (!isRecord(card) || card.v !== 1 || card.layout === undefined || card.layout === null)
    return null
  const layout = parseLayout(card.layout)
  return layout && sameLayout(publicLayout(layout), shown.layout) ? { ...shown, layout } : null
}

// The `about` register of a P2P server, read field by field: a malformed field reads as unset.
// `card`: the content of the event the register names, on a member's device that holds it.
// Without it the card is what an invite shows.
export const p2pAbout = (c: unknown, card?: unknown): ServerAbout => {
  if (c === null || typeof c !== 'object' || Array.isArray(c)) return NO_ABOUT
  const r = c as Record<string, unknown>
  const pic = parsePic(r.pic)
  const shown = r.preview === undefined ? undefined : registerPreview(r.preview)
  const whole = shown && cardRef(r) ? wholeCard(card, shown) : null
  return {
    text: aboutText(r.text),
    icon: iconKind(r.icon),
    ...(pic ? { pic } : {}),
    ...(shown === undefined ? {} : { preview: whole ?? shown }),
    ...(shown && cardRef(r) && !whole ? { partial: true as const } : {}),
  }
}

// What saving a card writes: the register's part, and the content event for members when the
// card has sections an invite does not show. `invite` gives the sections an invite shows.
export const cardWrite = (
  current: ServerAbout,
  edit: PreviewEdit,
  invite: (layout: PreviewLayout) => PreviewLayout | null
): { preview: SavedPreview; members: { v: 1; layout: PreviewLayout } | null } => {
  if (current.partial) throw new Error('Reload the server preview before saving.')
  const next = nextPreview(current.preview, edit)
  const shown = invite(next.layout)
  if (!shown) throw new Error('Reload the server preview before saving.')
  return {
    preview: { revision: next.revision, layout: shown },
    members: sameLayout(shown, next.layout) ? null : { v: 1, layout: next.layout },
  }
}

export interface AboutChange {
  text?: string | null
  icon?: ServerIconKind
  // A P2P server's picture: null removes it.
  pic?: P2pPic | null
  preview?: PreviewEdit
}

// The register's card as a save writes it (`cardWrite`), naming the event for members.
export interface CardRegister {
  preview: SavedPreview
  members: string | null
}

// What a save changes: only the fields that differ from what is saved.
export const aboutChange = (saved: ServerAbout, text: string, icon: ServerIconKind) => {
  const out: AboutChange = {}
  const next = cleanAbout(text) || null
  if (next !== saved.text) out.text = next
  if (icon !== saved.icon) out.icon = icon
  return out.text === undefined && out.icon === undefined ? null : out
}

// The next `about` write: the admitted content with only our fields changed, so fields a
// newer app wrote stay.
export const p2pAboutContent = (
  current: Record<string, unknown> | null,
  change: Omit<AboutChange, 'preview'>,
  card?: CardRegister
): Record<string, unknown> => {
  const out: Record<string, unknown> = { ...(current ?? {}) }
  if (card) out.preview = { ...card.preview, ...(card.members ? { members: card.members } : {}) }
  if (change.text !== undefined) {
    if (change.text === null) delete out.text
    else out.text = clipped(cleanAbout(change.text), ABOUT_MAX)
  }
  if (change.icon !== undefined) out.icon = change.icon
  if (change.pic !== undefined) {
    if (change.pic === null) delete out.pic
    else out.pic = picWire(change.pic)
  }
  return out
}

export const hostedAboutPatch = (change: AboutChange) => ({
  ...(change.preview
    ? {
        preview: { revision: change.preview.before.revision, layout: change.preview.layout },
      }
    : {}),
  ...(change.text !== undefined ? { description: change.text } : {}),
  ...(change.icon !== undefined ? { icon_kind: change.icon } : {}),
})
