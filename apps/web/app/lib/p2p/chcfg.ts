import { isRecord } from '../bytes'
import { looksLikeEmoji } from '../emoji'
import {
  ARCHIVE_DELAYS,
  cleanLabel,
  defaultForum,
  FORUM_LIMIT,
  isPostType,
  POST_TYPES,
  sortChoices,
  type ForumOptions,
  type ForumTag,
} from '../forum/rules'
import { b64u, bytesOf, canonical, randomBytes } from './canonical'
import { isEventId } from './content'

// Forum settings are also used by standalone clients before the shared permission WASM has
// loaded. Keep the wire's deterministic comparison available during that short bootstrap window.
const fallbackCanonical = (value: unknown): string => {
  if (value === null) return 'null'
  if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean')
    return JSON.stringify(value)
  if (Array.isArray(value)) return `[${value.map(fallbackCanonical).join(',')}]`
  if (typeof value === 'object') {
    const record = value as Record<string, unknown>
    return `{${Object.keys(record)
      .filter(key => record[key] !== undefined)
      .sort()
      .map(key => `${JSON.stringify(key)}:${fallbackCanonical(record[key])}`)
      .join(',')}}`
  }
  return 'null'
}
const forumCanonical = (value: unknown) => {
  try {
    return canonical(value)
  } catch {
    return fallbackCanonical(value)
  }
}
const forumCanonicalBytes = (value: unknown) => new TextEncoder().encode(forumCanonical(value))

type Chunk = { ch: string; part: string; rev: string; i: number; n: number; v: unknown }
type Parts = Record<string, unknown>
const partNames = ['base', 'tags', 'guide', ...POST_TYPES.map(t => 'tpl:' + t)]
const maxChunks = (p: string) => (p === 'base' ? 1 : p === 'tags' ? 4 : p === 'guide' ? 5 : 3)
const shortId = (v: unknown): v is string =>
  typeof v === 'string' && v.length === 11 && bytesOf(v, 8) !== null
const integer = (v: unknown, max: number): v is number =>
  typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 && v <= max
const oneOf = <T extends string>(xs: readonly T[], v: unknown, fallback: T) =>
  xs.find(x => x === v) ?? fallback
const emoji = (v: unknown) =>
  typeof v === 'string' && v.length <= 64 && looksLikeEmoji(v) ? v : null
const clean = (s: string) =>
  s
    .replace(/\r\n?/g, '\n')
    .replace(/[\p{Cc}\p{Cs}]/gu, x => (x === '\n' || x === '\t' ? x : ''))
    .normalize('NFC')
const text = (v: unknown, n: number) =>
  typeof v === 'string' ? Array.from(clean(v)).slice(0, n).join('') : ''

function tagsOf(raw: unknown): ForumTag[] {
  if (!Array.isArray(raw)) return []
  const tags = new Map<string, ForumTag>()
  for (const t of raw.slice(0, FORUM_LIMIT.tags)) {
    if (!isRecord(t) || !shortId(t.id) || tags.has(t.id) || typeof t.name !== 'string') continue
    const name = cleanLabel(t.name)
    if (!name || Array.from(name).length > FORUM_LIMIT.tagName) continue
    const icon = emoji(t.emoji)
    tags.set(t.id, {
      id: t.id,
      name,
      pos: integer(t.pos, FORUM_LIMIT.tags) ? t.pos : tags.size,
      ...(t.mod === true ? { mod: true } : {}),
      ...(integer(t.color, 0xffffff) ? { color: t.color } : {}),
      ...(icon ? { emoji: icon } : {}),
    })
  }
  return [...tags.values()].sort((a, b) => a.pos - b.pos)
}

function fromParts(parts: Parts): ForumOptions {
  const b = isRecord(parts.base) ? parts.base : {}
  const types = Array.isArray(b.types)
    ? [...new Set(b.types.slice(0, POST_TYPES.length).filter(isPostType))]
    : []
  if (!types.length) types.push('discussion')
  const votes = oneOf(['off', 'up', 'updown'] as const, b.votes, 'off')
  const sort = oneOf(sortChoices(votes), b.sort, 'activity')
  const templates: ForumOptions['templates'] = {}
  for (const type of POST_TYPES) {
    const template = text(parts['tpl:' + type], FORUM_LIMIT.template)
    if (template) templates[type] = template
  }
  return {
    guidelines: text(parts.guide, FORUM_LIMIT.guidelines),
    templates,
    types,
    votes,
    tags: tagsOf(parts.tags),
    sort,
    layout: b.layout === 'gallery' ? 'gallery' : 'list',
    default_reaction: emoji(b.default_reaction),
    default_type: types.find(t => t === b.default_type) ?? types[0],
    posting: oneOf(['members', 'moderators', 'roles'] as const, b.posting, 'members'),
    // A role is named by its creation event. Only channels, tags and revisions use short ids.
    post_roles: Array.isArray(b.post_roles)
      ? b.post_roles.slice(0, FORUM_LIMIT.roles).filter(isEventId)
      : [],
    require_tag: b.require_tag === true,
    reply_slowmode: integer(b.reply_slowmode, FORUM_LIMIT.slow) ? b.reply_slowmode : 0,
    archive_after: ARCHIVE_DELAYS.find(n => n === b.archive_after) ?? defaultForum.archive_after,
    close_solved_after:
      integer(b.close_solved_after, 2592000) && b.close_solved_after >= 3600
        ? b.close_solved_after
        : 0,
    auto_follow: b.auto_follow !== false,
    hide_downloads: b.hide_downloads === true,
  }
}

interface Write {
  index: number
  author: string
  device: string
  seq: number
  content: Record<string, unknown>
}

// Only the first chunk of each complete, single-device write enters the ACL register.
export function forumConfig(
  ch: string,
  writes: Iterable<Write>,
  winner: (indices: number[]) => number | undefined
): ForumOptions | undefined {
  const groups = new Map<
    string,
    { part: string; n: number; chunks: Map<number, Write>; bad: boolean }
  >()
  for (const w of writes) {
    const c = w.content
    const part = partNames.find(p => p === c.part)
    if (
      !part ||
      c.ch !== ch ||
      !shortId(c.rev) ||
      !integer(c.n, maxChunks(part)) ||
      !c.n ||
      !integer(c.i, c.n - 1) ||
      c.v === undefined
    )
      continue
    const key = [w.author, part, c.rev].join('\0')
    let group = groups.get(key)
    if (!group) groups.set(key, (group = { part, n: c.n, chunks: new Map(), bad: false }))
    if (group.n !== c.n || group.chunks.has(c.i)) group.bad = true
    else group.chunks.set(c.i, w)
  }
  const entries = new Map<string, Map<number, unknown>>()
  for (const { part, n, chunks, bad } of groups.values()) {
    const first = chunks.get(0)
    if (!first || bad || n !== chunks.size) continue
    const all = Array.from({ length: n }, (_, i) => chunks.get(i)!)
    if (all.some((w, i) => w.device !== first.device || (i && all[i - 1].seq >= w.seq))) continue
    const values = all.map(w => w.content.v)
    let value: unknown
    if (part === 'base') {
      if (!isRecord(values[0])) continue
      value = values[0]
    } else if (part === 'tags') {
      if (!values.every(Array.isArray)) continue
      value = values.flat()
    } else {
      if (!values.every(v => typeof v === 'string')) continue
      value = values.join('')
    }
    let candidates = entries.get(part)
    if (!candidates) entries.set(part, (candidates = new Map()))
    candidates.set(first.index, value)
  }
  const parts: Parts = {}
  for (const [part, candidates] of entries) {
    const index = winner([...candidates.keys()])
    if (index !== undefined) parts[part] = candidates.get(index)
  }
  return Object.keys(parts).length ? fromParts(parts) : undefined
}

const partsOf = ({ tags, guidelines, templates, ...base }: ForumOptions): Parts => {
  const out: Parts = { base, tags, guide: clean(guidelines) }
  for (const type of POST_TYPES) out['tpl:' + type] = clean(templates[type] ?? '')
  return out
}

function split(ch: string, part: string, rev: string, value: unknown) {
  const event = (v: unknown, i: number, n: number): Chunk => ({ ch, part, rev, i, n, v })
  const max = maxChunks(part)
  const items: unknown[] =
    typeof value === 'string' ? Array.from(value) : Array.isArray(value) ? value : [value]
  const slice = (start: number, end: number) => {
    const xs = items.slice(start, end)
    return part === 'base' ? value : part === 'tags' ? xs : xs.join('')
  }
  const values: unknown[] = []
  let start = 0
  do {
    let lo = start
    let hi = items.length
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2)
      if (forumCanonicalBytes(event(slice(start, mid), 0, max)).length <= 4096) lo = mid
      else hi = mid - 1
    }
    if ((lo === start && items.length) || values.length === max)
      throw new Error('These settings are too large for this forum')
    values.push(slice(start, lo))
    start = lo
  } while (start < items.length)
  return values.map((v, i) => event(v, i, values.length))
}

// Normalize a local edit before comparing the signed parts. Never clip an admin’s
// input to the wire limits or widen a role restriction if all its roles vanished.
export function forumEdits(draft: ForumOptions, roles: ReadonlySet<string>): ForumOptions {
  const tags = draft.tags.map((tag, pos) => ({ ...tag, pos, name: cleanLabel(tag.name) }))
  if (tags.some(t => !t.name || Array.from(t.name).length > FORUM_LIMIT.tagName))
    throw new Error('Give each tag a name of up to 24 characters.')
  if (new Set(tags.map(t => t.name.toLowerCase())).size !== tags.length)
    throw new Error('Give each tag a different name.')
  if (draft.require_tag && !tags.length) throw new Error('Add a tag first.')
  if (draft.require_tag && draft.posting !== 'moderators' && !tags.some(t => !t.mod))
    throw new Error('Add a tag that members can apply or turn off required tags.')
  const post_roles = [...new Set(draft.post_roles.filter(id => roles.has(id) && isEventId(id)))]
  if (draft.posting === 'roles' && !post_roles.length)
    throw new Error('Choose at least one role that can post.')
  if (!integer(draft.reply_slowmode, FORUM_LIMIT.slow))
    throw new Error('Use a whole number of seconds from 0 to 21,600.')
  const guidelines = clean(draft.guidelines)
  if (Array.from(guidelines).length > FORUM_LIMIT.guidelines)
    throw new Error('Keep the guidelines to 4,000 characters.')
  const templates: ForumOptions['templates'] = {}
  for (const type of POST_TYPES) {
    const body = clean(draft.templates[type] ?? '')
    if (Array.from(body).length > FORUM_LIMIT.template)
      throw new Error('Keep each post template to 2,000 characters.')
    if (body) templates[type] = body
  }
  return {
    ...draft,
    tags,
    guidelines,
    templates,
    post_roles,
    reply_slowmode: draft.reply_slowmode || 0,
  }
}

export function forumSave(
  ch: string,
  previous: ForumOptions,
  next: ForumOptions,
  remaining: number,
  newId = () => b64u(randomBytes(8))
) {
  if (!shortId(ch)) throw new Error('Unknown forum')
  const before = partsOf(previous)
  const after = partsOf(next)
  if (forumCanonical(partsOf(fromParts(after))) !== forumCanonical(after))
    throw new Error('Review the forum settings and try again')
  const writes: Chunk[] = []
  for (const part of partNames) {
    if (forumCanonical(before[part]) === forumCanonical(after[part])) continue
    const rev = newId()
    if (!shortId(rev)) throw new Error('Cannot save these settings')
    writes.push(...split(ch, part, rev, after[part]))
  }
  if (!integer(remaining, Number.MAX_SAFE_INTEGER) || remaining < writes.length)
    throw new Error(
      'Other members need to see your earlier changes first. Try again when someone is online.'
    )
  return writes
}
