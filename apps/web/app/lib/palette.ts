import { micGate } from './mic_gate'
import { bindLabel, type Binds } from './voice_input'
import type { AccountSession } from './client/session'
import { create } from 'zustand'
import type { LucideIcon } from 'lucide-react'
import { fuzzyMatcher } from './fuzzy'
import { defineSetting } from './settings'
import { fitting, guarded, int, jsonOr, lit, num, obj, orElse } from './schema'

// The command palette registers its opener here; Home and the mobile headers offer it once it did.
interface PaletteState {
  open: ((account: AccountSession) => void) | null
}

export const usePalette = create<PaletteState>(() => ({ open: null }))

export const registerPalette = (open: PaletteState['open']) => usePalette.setState({ open })

// The key that opens the palette as it is bound now, or null while it has none.
export const paletteShortcut = (binds: Binds = micGate.settings().binds): string | null => {
  const first = binds.palette[0]
  return first ? bindLabel(first) : null
}

export const isMac = () =>
  typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform || '')

// What the text typed so far asks for. A leading prefix narrows the list.
export type PaletteMode = 'all' | 'channels' | 'people' | 'commands' | 'api' | 'help'

export const PREFIXES: { prefix: string; mode: PaletteMode; label: string }[] = [
  { prefix: '#', mode: 'channels', label: 'Channels' },
  { prefix: '@', mode: 'people', label: 'People' },
  { prefix: '>', mode: 'commands', label: 'Commands' },
  { prefix: '/', mode: 'api', label: 'API' },
  { prefix: '?', mode: 'help', label: 'Help' },
]

// Guests have no API console (its document needs an account), so no `/` chip or help row.
export const prefixesFor = (guest: boolean) =>
  guest ? PREFIXES.filter(p => p.mode !== 'api') : PREFIXES

export const parseQuery = (text: string): { mode: PaletteMode; q: string } => {
  const t = text.trimStart()
  const hit = PREFIXES.find(p => t.startsWith(p.prefix))
  return hit ? { mode: hit.mode, q: t.slice(1).trim() } : { mode: 'all', q: t.trim() }
}

// A command's argument: free text (checked by `check`) or a pick from `choices`.
export interface ArgChoice {
  value: string
  label: string
  subtitle?: string
}

export interface ArgSpec {
  placeholder: string
  // An error text, or null when the text can be used.
  check?: (text: string) => string | null
  choices?: ArgChoice[]
}

export type PaletteGroup =
  | 'here'
  | 'selection'
  | 'recent'
  | 'navigation'
  | 'people'
  | 'commands'
  | 'friends'
  | 'settings'
  | 'messages'
  | 'api'
  | 'help'

export const GROUP_LABELS: Record<PaletteGroup, string> = {
  here: 'Here',
  selection: 'Selected messages',
  recent: 'Recent',
  navigation: 'Go to',
  people: 'People',
  commands: 'Commands',
  friends: 'Friends',
  settings: 'Settings',
  messages: 'Messages',
  api: 'API',
  help: 'Help',
}

// One row of the palette. `id` is stable across openings (it keys the usage counts).
export interface PaletteItem {
  id: string
  // The registered action that made this row.
  action?: string
  disabled?: boolean
  title: string
  subtitle?: string
  // Original words for an explicit reveal when this row already has filtered display text.
  originalTitle?: string
  originalSubtitle?: string
  group: PaletteGroup
  icon?: LucideIcon
  keywords?: string[]
  // Other names matched as strongly as the title.
  aliases?: string[]
  danger?: boolean
  // The title (or the subtitle) is a name: blurred in streamer mode.
  name?: boolean
  subtitleName?: boolean
  // Your own text (a server you created, your notes): never masked for you.
  own?: boolean
  hint?: string
  // Running it changes what the palette shows instead of closing it.
  keepOpen?: boolean
  arg?: ArgSpec
  steps?: ArgSpec[]
  initial?: string[]
  cancel?: (values: string[]) => void
  available?: () => boolean
  // `arg` is the text or choice value when the item has an `arg`.
  run: (arg?: string, rest?: string[]) => void | Promise<void>
}

// Whether `item` shows text the personal filter masks (its title or subtitle name).
export const hasMasked = (item: PaletteItem | undefined, mask: (text: string) => string) =>
  !!item &&
  (!!item.originalTitle ||
    !!item.originalSubtitle ||
    (!item.own &&
      ((!!item.name && mask(item.title) !== item.title) ||
        (!!item.subtitleName && !!item.subtitle && mask(item.subtitle) !== item.subtitle))))

export interface PaletteCommand extends PaletteItem {
  // Also offered when the text starts with this after `/` (for example `/poll`).
  slash?: string
  // Reads the whole typed text as this command with its argument ("add friends alice bob"),
  // or null when the text is something else.
  parse?: (text: string) => string | null
}

// Usage counts per item id, for ranking by frecency.
export interface Usage {
  n: number
  at: number
}

export type UsageMap = Record<string, Usage>

const DAY = 86_400_000

export const frecency = (u: Usage | undefined, now: number) =>
  u ? Math.log2(1 + u.n) * 6 + 14 * Math.pow(0.5, Math.max(0, now - u.at) / (3 * DAY)) : 0

export interface Ranked<T> {
  item: T
  score: number
  hits: number[]
  // A command named explicitly by its title, alias or keyword.
  direct?: boolean
}

type SearchItem = Pick<PaletteItem, 'id' | 'action' | 'title' | 'keywords' | 'subtitle' | 'aliases'>

// Combine terms from the offered command's labels, never from message text,
// saved request arguments or API paths.
function commandMatch(item: SearchItem, q: string, words: string[]) {
  if (!item.action) return 0
  const title = item.title.toLowerCase()
  if (
    title === q ||
    title === 'open ' + q ||
    title === 'settings: ' + q ||
    title === q + ' feed' ||
    item.aliases?.some(a => a.toLowerCase() === q)
  )
    return 3
  if (item.keywords?.some(k => k.toLowerCase() === q)) return 2
  // "compose mail", "keyboard settings", "switch instance", etc. The
  // existing fuzzy matcher still handles longer queries and abbreviations.
  if (words.length < 2 || words.length > 6 || words.some(w => w.length < 2)) return 0
  const terms = [title, ...(item.aliases ?? []), ...(item.keywords ?? [])]
  if (item.action === 'switch_to_actor' && item.subtitle) terms.push(item.subtitle)
  const labels = terms
    .join(' ')
    .toLowerCase()
    .split(/[\s:]+/)
  if (words.every(w => labels.includes(w))) return 2
  return words.every(w => labels.some(label => label.startsWith(w))) ? 1 : 0
}

// Items matching `q`, best first: the fuzzy score of the title (or, a bit less, of a keyword or
// the subtitle) plus usage. Explicit command names precede loose matches, even
// after heavy use of another command. An empty query sorts only by usage.
export const rank = <T extends SearchItem>(
  items: readonly T[],
  q: string,
  usage: UsageMap,
  now: number
): Ranked<T>[] => {
  const out: (Ranked<T> & { match: number })[] = []
  const search = fuzzyMatcher(q)
  items.forEach(item => {
    const used = frecency(Object.hasOwn(usage, item.id) ? usage[item.id] : undefined, now)
    if (!q) {
      out.push({ item, score: used, hits: [], match: 0 })
      return
    }
    const title = search.match(item.title)
    let best = title ? title.score : -Infinity
    for (const a of item.aliases ?? []) {
      const score = search.score(a)
      if (score !== null) best = Math.max(best, score)
    }
    for (const k of item.keywords ?? []) {
      const score = search.score(k)
      if (score !== null) best = Math.max(best, score * 0.7)
    }
    if (item.subtitle) {
      const score = search.score(item.subtitle)
      if (score !== null) best = Math.max(best, score * 0.7)
    }
    const match = commandMatch(item, search.phrase, search.words)
    if (match) best = Math.max(best, 0)
    if (best === -Infinity) return
    out.push({ item, score: best + used, hits: title?.hits ?? [], match })
  })
  out.sort((a, b) => b.match - a.match || b.score - a.score)
  return out.map(({ item, score, hits, match }) =>
    match >= 2 ? { item, score, hits, direct: true } : { item, score, hits }
  )
}

// Local state per account (`rchat_palette:{username|guest}`): usage counts and the index mode.
export type IndexMode = 'off' | 'loaded' | 'full'

export interface PalettePrefs {
  v: 1
  used: UsageMap
  index: IndexMode
}

export const USED_MAX = 300

export const EMPTY_PALETTE: PalettePrefs = { v: 1, used: {}, index: 'off' }

export const palettePrefsKey = (username: string | null) => `rchat_palette:${username ?? 'guest'}`

const isMode = (x: unknown): x is IndexMode => x === 'off' || x === 'loaded' || x === 'full'

const capUsage = (used: UsageMap): UsageMap => {
  const entries = Object.entries(used)
  if (entries.length <= USED_MAX) return used
  entries.sort((a, b) => b[1].at - a[1].at)
  return Object.fromEntries(entries.slice(0, USED_MAX))
}

const usage = obj({
  n: int({ min: 1 }).map(n => Math.min(n, 1_000_000)),
  at: num({ min: 0 }),
})

const palettePrefs = obj({
  v: lit(1),
  used: orElse(fitting(usage), {}),
  index: orElse(guarded(isMode, 'an index mode'), 'off'),
})

export const parsePalette = (raw: string | null): PalettePrefs => {
  const read = jsonOr(raw, palettePrefs, null)
  if (!read) return EMPTY_PALETTE
  const used = Object.entries(read.used).filter(([id]) => id.length > 0 && id.length <= 200)
  return { v: 1, used: capUsage(Object.fromEntries(used)), index: read.index }
}

export const paletteValue = (prefs: PalettePrefs) => JSON.stringify(prefs)

export const palettePrefsSetting = defineSetting<PalettePrefs, [string | null]>({
  scope: 'account',
  key: palettePrefsKey,
  decode: parsePalette,
  encode: paletteValue,
})

export const noteUse = (prefs: PalettePrefs, id: string, now: number): PalettePrefs => {
  const before = Object.hasOwn(prefs.used, id) ? prefs.used[id] : undefined
  return {
    ...prefs,
    used: capUsage({ ...prefs.used, [id]: { n: (before?.n ?? 0) + 1, at: now } }),
  }
}
