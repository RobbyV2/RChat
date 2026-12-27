import { arr, bool, choice, int, jsonObject, lit, obj, str, tagged, type Infer } from '../schema'
import type { Live } from '../place/live'
import type { AppTiles } from './apps'
import type { Speakers } from './content'
import type { PreviewSchedule } from './events'
import { previewSize, sizeOf, type BlockSize } from './size'

export const MAX_BLOCKS = 6
export const MAX_TOPICS = 5
export const MAX_NOTE = 160
export const MAX_TOPIC = 24

const line = (max: number) =>
  str({ min: 1, max }).refine(
    text => text.trim() === text && !/[\p{Cc}\u2028\u2029\u202a-\u202e\u2066-\u2069]/u.test(text),
    'one line of text'
  )

const size = previewSize.optional()
const visible = { audience: choice('members', 'invite'), size }
const internal = { audience: lit('members'), size }
const block = tagged('kind', {
  about: obj(visible),
  note: obj({ ...visible, text: line(MAX_NOTE) }),
  topics: obj({
    ...visible,
    tags: arr(line(MAX_TOPIC), { max: MAX_TOPICS }).refine(
      tags => tags.length > 0 && new Set(tags.map(topicKey)).size === tags.length,
      'distinct topics'
    ),
  }),
  online: obj(internal),
  members: obj(internal),
  voice: obj(internal),
  events: obj(internal),
  channel: obj({ ...internal, id: line(128), snippet: bool.optional() }),
  app: obj({ ...internal, app: int({ min: 1 }) }),
})

export type Block = Infer<typeof block>
export type Audience = Block['audience']

export function topicKey(text: string) {
  return text.normalize('NFKC').toLowerCase().replace(/\s+/gu, ' ').trim()
}

export const blockKey = (b: Block) => (b.kind === 'channel' ? 'channel/' + b.id : b.kind)

const preview = obj({
  v: lit(1),
  blocks: arr(block, { max: MAX_BLOCKS }).refine(
    all => new Set(all.map(blockKey)).size === all.length,
    'one of each block or channel'
  ),
})

export type PreviewLayout = Infer<typeof preview>

export const defaultLayout: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'about', audience: 'invite' },
    { kind: 'online', audience: 'members' },
  ],
}

// Leave extensions intact on read-modify-write by declining to edit a newer document.
export function parseLayout(raw: unknown): PreviewLayout | null {
  if (raw === undefined || raw === null) return defaultLayout
  const result = preview.parse(raw)
  if (!result.ok) return null
  const input = raw as Record<string, unknown>
  if (Object.keys(input).some(name => name !== 'v' && name !== 'blocks')) return null
  const source = input.blocks as Record<string, unknown>[]
  const { blocks } = result.value
  if (blocks.length !== source.length) return null
  if (blocks.some((b, i) => Object.keys(source[i]).some(name => !Object.hasOwn(b, name))))
    return null
  return result.value
}

export function publicLayout(layout: PreviewLayout): PreviewLayout {
  return { v: 1, blocks: layout.blocks.filter(b => b.audience === 'invite') }
}

export interface PreviewFacts {
  description: string | null
  counts: { members: number; online: number } | null
  voice: number
  speakers?: () => Speakers | undefined
  snippet?: (channel: string) => Live<string | null> | undefined
  apps?: AppTiles
  schedule?: () => PreviewSchedule | undefined
  channels: ReadonlyMap<string, { name: string; kind: 'text' | 'forum' | 'voice' }>
}

export type VisibleBlock = { size?: BlockSize } & (
  | { kind: 'about' | 'note'; text: string }
  | { kind: 'topics'; tags: string[] }
  | { kind: 'members' | 'online'; count: number }
  | { kind: 'voice'; count: number; speakers?: Speakers }
  | { kind: 'channel'; id: string; name: string; voice: boolean; snippet?: Live<string | null> }
  | { kind: 'app'; app: number; apps: AppTiles }
  | { kind: 'events'; schedule: PreviewSchedule }
)

export function visibleBlocks(
  layout: PreviewLayout,
  facts: PreviewFacts,
  audience: Audience,
  filter: (text: string) => string
): VisibleBlock[] {
  const shown: VisibleBlock[] = []
  for (const b of layout.blocks) {
    if (audience === 'invite' && b.audience !== 'invite') continue
    const show = (value: VisibleBlock) => {
      if (b.size) value.size = b.size
      shown.push(value)
    }
    switch (b.kind) {
      case 'about':
      case 'note': {
        const text = b.kind === 'note' ? b.text : facts.description
        if (text) show({ kind: b.kind, text: filter(text) })
        break
      }
      case 'topics':
        show({ kind: b.kind, tags: b.tags.map(filter) })
        break
      case 'members':
      case 'online':
        if (facts.counts) show({ kind: b.kind, count: facts.counts[b.kind] })
        break
      case 'voice': {
        if (facts.voice > 0) {
          const speakers = facts.counts && facts.speakers?.()
          show({ kind: b.kind, count: facts.voice, ...(speakers ? { speakers } : {}) })
        }
        break
      }
      case 'app':
        if (audience === 'members' && facts.apps)
          show({ kind: b.kind, app: b.app, apps: facts.apps })
        break
      case 'events': {
        const schedule = audience === 'members' ? facts.schedule?.() : undefined
        if (schedule) show({ kind: b.kind, schedule })
        break
      }
      case 'channel': {
        const channel = facts.channels.get(b.id)
        if (channel) {
          const snippet =
            b.snippet && channel.kind === 'text' && audience === 'members'
              ? facts.snippet?.(b.id)
              : undefined
          show({
            kind: b.kind,
            id: b.id,
            name: filter(channel.name),
            voice: channel.kind === 'voice',
            ...(snippet ? { snippet } : {}),
          })
        }
        break
      }
    }
  }
  return shown
}

export function moveBlock(layout: PreviewLayout, key: string, by: -1 | 1): PreviewLayout {
  const at = layout.blocks.findIndex(b => blockKey(b) === key)
  const to = at + by
  if (at < 0 || to < 0 || to >= layout.blocks.length) return layout
  const blocks = layout.blocks.slice()
  blocks.splice(to, 0, ...blocks.splice(at, 1))
  return { ...layout, blocks }
}

export function putBlock(layout: PreviewLayout, next: Block): PreviewLayout | null {
  const blocks = layout.blocks.slice()
  const at = blocks.findIndex(b => blockKey(b) === blockKey(next))
  if (at < 0) blocks.push(next)
  else blocks[at] = next
  return parseLayout({ v: 1, blocks })
}

export interface SavedPreview {
  revision: number
  layout: PreviewLayout
}

const stored = obj({ revision: int({ min: 1 }), layout: jsonObject })
export const initialPreview: SavedPreview = { revision: 0, layout: defaultLayout }

// Missing means the built-in card. A document we cannot edit remains read-only.
export function savedPreview(value: unknown): SavedPreview | null {
  if (value === undefined) return initialPreview
  const parsed = stored.parse(value)
  if (!parsed.ok || Object.keys(value as object).length !== 2) return null
  const layout = parseLayout(parsed.value.layout)
  return layout ? { revision: parsed.value.revision, layout } : null
}

function sameBlock(a: Block, b: Block): boolean {
  if (a.kind !== b.kind || a.audience !== b.audience || sizeOf(a) !== sizeOf(b)) return false
  switch (a.kind) {
    case 'channel':
      return b.kind === 'channel' && a.id === b.id && !!a.snippet === !!b.snippet
    case 'app':
      return b.kind === 'app' && a.app === b.app
    case 'note':
      return b.kind === 'note' && a.text === b.text
    case 'topics':
      return (
        b.kind === 'topics' &&
        a.tags.length === b.tags.length &&
        a.tags.every((t, i) => t === b.tags[i])
      )
    case 'about':
    case 'members':
    case 'online':
    case 'voice':
    case 'events':
      return true
  }
}

export function sameLayout(a: PreviewLayout, b: PreviewLayout) {
  return (
    a.v === b.v &&
    a.blocks.length === b.blocks.length &&
    a.blocks.every((block, i) => sameBlock(block, b.blocks[i]))
  )
}

export function samePreview(a: SavedPreview, b: SavedPreview) {
  return a.revision === b.revision && sameLayout(a.layout, b.layout)
}

export interface PreviewEdit {
  before: SavedPreview
  layout: PreviewLayout
}

export function nextPreview(current: unknown, edit: PreviewEdit): SavedPreview {
  const before = savedPreview(current)
  const layout = edit.layout && parseLayout(edit.layout)
  if (
    !before ||
    !samePreview(before, edit.before) ||
    before.revision >= Number.MAX_SAFE_INTEGER ||
    !layout
  )
    throw new Error('Reload the server preview before saving.')
  return { revision: before.revision + 1, layout }
}
