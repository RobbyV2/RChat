import { isRecord } from '../bytes'
import {
  applyChange,
  canPost,
  changeProblem,
  cleanLabel,
  FORUM_LIMIT,
  isPostType,
  replyProblem,
  titleFrom,
  titleProblem,
  typeProblem,
  type ForumActor,
  type ForumOptions,
  type Needs,
  type PostChange,
  type PostState,
  type Vote,
} from '../forum/rules'
import { bytesOf } from './canonical'
import { isEventId, LIMITS } from './content'

export const V_MAX = 0x7fffffff
const next = (v: number) => Math.min(V_MAX, v + 1)
const counter = (v: unknown) =>
  v === undefined
    ? 0
    : typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 && v <= V_MAX
      ? v
      : null
const isVote = (x: unknown): x is Vote => x === 1 || x === -1 || x === 0
const bodyOf = (v: unknown) =>
  typeof v === 'string' &&
  v.length <= LIMITS.body * 2 &&
  v.trim() &&
  Array.from(v).length <= LIMITS.body
    ? v
    : null

export function needsOf(c: Record<string, unknown>): Needs {
  const body = bodyOf(c.body)
  const files = Array.isArray(c.att) ? c.att : []
  return {
    text: !!body,
    link: !!body && /https?:\/\/[^\s<>]+/iu.test(body),
    attachment: files.length > 0 || !!c.fwd,
    media: files.some(
      f => isRecord(f) && typeof f.mime === 'string' && /^(image|video)\//i.test(f.mime)
    ),
    poll: isRecord(c.poll),
  }
}

function label(value: unknown) {
  if (typeof value !== 'string' || value.length > 2 * FORUM_LIMIT.title) return null
  const title = cleanLabel(value)
  return titleProblem(title) ? null : title
}

function tagsOf(raw: unknown): string[] | null {
  if (!Array.isArray(raw) || raw.length > FORUM_LIMIT.attached) return null
  const ids = new Set<string>()
  for (const value of raw) {
    if (typeof value !== 'string' || value.length !== 11 || !bytesOf(value, 8)) return null
    ids.add(value)
  }
  return [...ids]
}

function changesOf(f: unknown): PostChange[] {
  if (!isRecord(f)) return []
  const changes: PostChange[] = []
  const title = label(f.title)
  if (title) changes.push({ field: 'title', value: title })
  const tags = tagsOf(f.tags)
  if (tags) changes.push({ field: 'tags', value: tags })
  if (isPostType(f.ptype)) changes.push({ field: 'ptype', value: f.ptype })
  if (f.answer === null || isEventId(f.answer)) changes.push({ field: 'answer', value: f.answer })
  if (typeof f.slow === 'number') changes.push({ field: 'slow', value: f.slow })
  for (const field of ['archived', 'closed', 'locked', 'wiki'] as const) {
    const value = f[field]
    if (typeof value === 'boolean') changes.push({ field, value })
  }
  for (const field of ['pin', 'faq'] as const) {
    const value = f[field]
    if (value === null || typeof value === 'number') changes.push({ field, value })
  }
  return changes
}

// The evaluator needs only bounded fields, never a second copy of a wiki's body.
export function forumFields(kind: string, c: Record<string, unknown>) {
  const v = counter(c.v)
  switch (kind) {
    case 'msg':
      if (c.thread) return { kind: 'reply' as const, v: v ?? 0 }
      return {
        kind: 'root' as const,
        has: needsOf(c),
        title: label(c.title) ?? titleFrom(bodyOf(c.body) ?? ''),
        type: isPostType(c.ptype) ? c.ptype : null,
        tags: tagsOf(c.tags) ?? [],
        closed: c.allow_replies === false,
      }
    case 'vote':
      return v !== null && isVote(c.val) ? { kind: 'vote' as const, v, value: c.val } : undefined
    case 'fpost':
      return v !== null ? { kind: 'fpost' as const, v, changes: changesOf(c.f) } : undefined
    case 'wedit':
      return v !== null && bodyOf(c.body) ? { kind: 'wedit' as const, v } : undefined
    case 'edit':
      return v !== null && bodyOf(c.body) ? { kind: 'edit' as const, v } : undefined
    default:
      return undefined
  }
}

export type ForumFields = NonNullable<ReturnType<typeof forumFields>>
type RootFields = Extract<ForumFields, { kind: 'root' }>
type Entry = { id: string; ts: number; actor: ForumActor; options: ForumOptions }
export type PostOp = Entry & Exclude<ForumFields, { kind: 'root' | 'reply' | 'vote' }>
export type VoteOp = Entry & Extract<ForumFields, { kind: 'vote' }>

export interface VoteCount {
  ups: number
  downs: number
  mine: Vote
  next: number
}

export interface ResolvedPost {
  state: PostState
  has: Needs
  next: number
  seen: string[]
  held: string | null
  wikiEdit: string | null
  editor: string | null
}

type Stamp = { v: number; ts: number; id: string }
const order = (a: Stamp, b: Stamp) =>
  a.v - b.v || a.ts - b.ts || (a.id < b.id ? -1 : a.id === b.id ? 0 : 1)

export function countVotes(
  author: string,
  mode: ForumOptions['votes'],
  me: string | undefined,
  votes: Iterable<VoteOp>
): VoteCount {
  const latest = new Map<string, VoteOp>()
  for (const vote of votes) {
    if (!vote.actor.send || vote.actor.id === author) continue
    const old = latest.get(vote.actor.id)
    if (!old || order(old, vote) < 0) latest.set(vote.actor.id, vote)
  }
  let ups = 0
  let downs = 0
  let mine: Vote = 0
  let v = 0
  for (const [id, vote] of latest) {
    const value = mode === 'off' || (mode === 'up' && vote.value < 0) ? 0 : vote.value
    if (value === 1) ups++
    if (value === -1) downs++
    if (id === me) {
      mine = value
      v = vote.v
    }
  }
  return { ups, downs, mine, next: next(v) }
}

export function initialState(root: Entry & RootFields) {
  const { actor, options, has } = root
  const ptype = root.type ?? options.default_type
  const tags = root.tags.filter(id =>
    options.tags.some(tag => tag.id === id && (!tag.mod || actor.moderator))
  )
  const held =
    canPost(options, actor) ??
    typeProblem(ptype, options, actor, has) ??
    (options.require_tag && !tags.length ? 'Pick at least one tag' : null)
  const state: PostState = {
    author: actor.id,
    title: root.title,
    tags,
    ptype,
    answer: null,
    pin: null,
    faq: null,
    closed: root.closed && ptype === 'announcement' ? { by: actor.id } : null,
    locked: false,
    archived: false,
    slow: options.reply_slowmode,
    wiki: false,
  }
  return { state, held }
}

// A counter is a position, not a link. Missing or redacted operations cannot block later ones.
// Process peers at one position against a frozen snapshot before advancing. This avoids a
// recursive closure walk even for a long history with a different counter on every write.
export function resolvePost(
  root: Entry & RootFields,
  current: ForumOptions,
  operations: PostOp[],
  reply: (id: string) => { v: number; actor: ForumActor } | null
) {
  const start = initialState(root)
  const timeline: { v: number; state: PostState }[] = []
  const valid: string[] = []
  let state = start.state
  let body: PostOp | undefined
  let highest = 0
  const below = (v: number) => {
    let lo = 0
    let hi = timeline.length
    while (lo < hi) {
      const mid = (lo + hi) >>> 1
      if (timeline[mid].v < v) lo = mid + 1
      else hi = mid
    }
    return timeline[lo - 1]?.state ?? start.state
  }
  const replyAllowed = (r: { v: number; actor: ForumActor }) =>
    !start.held && !replyProblem(below(r.v), r.actor)
  operations.sort(order)
  for (let i = 0; i < operations.length;) {
    const v = operations[i].v
    const before = state
    while (i < operations.length && operations[i].v === v) {
      const op = operations[i++]
      if (!op.actor.send) continue
      if (op.kind !== 'fpost') {
        const opEdit = op.actor.id === before.author
        if (
          !opEdit &&
          (op.kind === 'edit' || !(op.actor.moderator || (before.wiki && !before.locked)))
        )
          continue
        body = op
        if (op.kind === 'edit') continue
      } else {
        let changed = false
        const facts = {
          options: op.options,
          has: root.has,
          replyInPost: (id: string) => !!reply(id),
        }
        for (const change of op.changes) {
          if (changeProblem(before, change, op.actor, facts)) continue
          state = applyChange(state, change, op.actor.id)
          changed = true
        }
        if (!changed) continue
      }
      highest = v
      valid.push(op.id)
    }
    if (state !== before) timeline.push({ v, state })
  }
  const answer = state.answer ? reply(state.answer) : null
  if (state.ptype !== 'question' || !answer || !replyAllowed(answer))
    state = { ...state, answer: null }
  state = { ...state, tags: state.tags.filter(id => current.tags.some(t => t.id === id)) }
  const post: ResolvedPost = {
    state,
    held: start.held,
    has: root.has,
    next: next(highest),
    seen: valid.slice(-8).reverse(),
    editor: body?.kind === 'wedit' ? body.actor.id : null,
    wikiEdit: body?.kind === 'wedit' ? body.id : null,
  }
  return { post, replyAllowed }
}
