import * as views from './views'
import { fromWire, outranks, widened } from '../../perms'
import { SEPARATOR_LABEL_MAX, type SidebarMove } from '../../categories'
import { answer, core } from '../core_load'
import type { CategoryStyle, SeparatorStyle } from '../../types'
import { EVERYONE, rulesOf, tiered } from '../acl/rules'
import { CATEGORIES_MAX, SEPARATORS_MAX, type OverSum, type Summary } from '../acl/summary'
import { AGREED } from '../limits'
import { viewCan } from '../roles'
import { P, channelOf, channelsOf, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { addChannel, setOverwrite } from './emit'
import { ServerError, newShortId } from './types'

// Categories of a room (`category`, one register per id), the category of each channel
// (`chcat`, one per channel) and the separators of its channel list (`chsep`, one register per
// id). Every write starts from the current content, so fields of newer versions stay.

const NO_CATEGORY = 'Unknown category'
const RANKED_TEXT = "You can't copy the rules of a role or member ranked above you."
const FULL_TEXT = 'A channel synced with this category has no room for another rule.'

// Whether `me` may write an overwrite for `subj` (ranked above its subject; owners always): a
// role that is gone or a member who left can always be cleared.
const mayWrite = (s: Summary, me: string, subj: string) => {
  if (s.owners.includes(me)) return true
  const mine = tiered(rankOf(s, me))
  if (subj === `r:${EVERYONE}`) return outranks(mine, tiered(roleRank(s, EVERYONE)))
  if (subj.startsWith('r:'))
    return !s.roles[subj.slice(2)] || outranks(mine, tiered(roleRank(s, subj.slice(2))))
  const ik = subj.slice(2)
  return s.members[ik]?.m !== 'join' || outranks(mine, tiered(rankOf(s, ik)))
}

const categoryOf = (cx: ServerCtx, room: string, id: string) => {
  const c = cx.sumOf(room).categories?.[id]
  if (!c) throw new ServerError(NO_CATEGORY)
  return c
}

export { separatorContent } from './wire_helpers'

export interface CategoryPatch {
  name?: string
  pos?: number
  style?: CategoryStyle
}

export interface SeparatorPatch {
  label?: string
  style?: SeparatorStyle
  cat?: string | null
  pos?: number
}

type LayoutChange =
  | { op: 'createCategory'; id: string; name: string }
  | { op: 'editCategory'; id: string; patch: CategoryPatch }
  | { op: 'deleteCategory' | 'deleteSeparator'; id: string }
  | { op: 'createSeparator'; id: string; label: string; style: SeparatorStyle; cat: string | null }
  | { op: 'editSeparator'; id: string; patch: SeparatorPatch }
  | { op: 'place'; ch: string; cat: string | null }
  | ({ op: 'move' } & SidebarMove)

const messages = {
  category: NO_CATEGORY,
  separator: 'Unknown separator',
  channel: 'Unknown channel',
  item: 'Unknown list item',
  tooManyCategories: `A server can have at most ${CATEGORIES_MAX} categories.`,
  tooManySeparators: `A server can have at most ${SEPARATORS_MAX} separators.`,
  label: `A separator label can have at most ${SEPARATOR_LABEL_MAX} characters, without line breaks.`,
  manager: 'You cannot manage channels here.',
  position: 'Move a channel or category to make room.',
}

type Writes =
  { Ok: { kind: string; body: Record<string, unknown> }[] } | { Err: keyof typeof messages }

function layout(cx: ServerCtx, room: string, request: LayoutChange) {
  return cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    const s = cx.sumOf(room)
    const view = request.op === 'move' ? views.view(cx, room) : null
    // The list the editor can reorder may omit channels. Appending a separator
    // still uses the end of the full list.
    const rows =
      request.op === 'move'
        ? (view?.channels ?? [])
        : request.op === 'createSeparator' || request.op === 'editSeparator'
          ? channelsOf(s, cx.local.display)
          : []
    const channels =
      request.op === 'place'
        ? { [request.ch]: s.channels[request.ch] }
        : Object.fromEntries(
            rows.map(c => [c.id, request.op === 'move' ? s.channels[c.id] : { pos: c.pos }])
          )
    const state = {
      nameMax: cx.local.server.nameMax,
      categories: s.categories ?? {},
      separators: s.separators ?? {},
      placements: s.chcats ?? {},
      channels,
      manager: !!view && viewCan(view, P.ManageChannels),
    }
    const edits = answer<Writes>(
      core().serverLayout(JSON.stringify(request), JSON.stringify(state))
    )
    if ('Err' in edits) throw new ServerError(messages[edits.Err])
    let last = ''
    for (const { kind, body } of edits.Ok) last = await cx.emitNow(room, kind, () => body)
    return last
  })
}

export async function createCategory(cx: ServerCtx, room: string, name: string) {
  const id = newShortId()
  await layout(cx, room, { op: 'createCategory', id, name })
  return id
}

export function editCategory(cx: ServerCtx, room: string, id: string, patch: CategoryPatch) {
  return layout(cx, room, { op: 'editCategory', id, patch })
}

export function deleteCategory(cx: ServerCtx, room: string, id: string) {
  return layout(cx, room, { op: 'deleteCategory', id })
}

export async function createSeparator(
  cx: ServerCtx,
  room: string,
  label: string,
  style: SeparatorStyle,
  cat: string | null
) {
  const id = newShortId()
  await layout(cx, room, { op: 'createSeparator', id, label, style, cat })
  return id
}

export function editSeparator(cx: ServerCtx, room: string, id: string, patch: SeparatorPatch) {
  return layout(cx, room, { op: 'editSeparator', id, patch })
}

export function deleteSeparator(cx: ServerCtx, room: string, id: string) {
  return layout(cx, room, { op: 'deleteSeparator', id })
}

export function placeChannel(cx: ServerCtx, room: string, ch: string, cat: string | null) {
  return layout(cx, room, { op: 'place', ch, cat })
}

export async function moveInList(cx: ServerCtx, room: string, move: SidebarMove) {
  await layout(cx, room, { op: 'move', ...move })
}

const sameOver = (a: OverSum | undefined, b: OverSum | undefined) =>
  (a?.allow ?? 0) === (b?.allow ?? 0) && (a?.deny ?? 0) === (b?.deny ?? 0)

// The channels that copy category `cat`'s overwrites.
const copiesOf = (cx: ServerCtx, room: string, cat: string) =>
  Object.entries(cx.sumOf(room).chcats ?? {})
    .filter(([ch, c]) => c.cat === cat && c.sync && channelOf(cx.sumOf(room), ch))
    .map(([ch]) => ch)

// A category's overwrite for `subj` (allow and deny 0 clear it), then the same overwrite in every
// channel that copies the category.
export async function setCategoryOverwrite(
  cx: ServerCtx,
  room: string,
  cat: string,
  subj: string,
  o: OverSum,
  reason?: string
) {
  categoryOf(cx, room, cat)
  const adds = o.allow !== 0 || o.deny !== 0
  for (const ch of copiesOf(cx, room, cat)) {
    const ov = cx.sumOf(room).overwrites?.[ch] ?? {}
    if (adds && !ov[subj] && Object.keys(ov).length >= AGREED.overwrites)
      throw new ServerError(FULL_TEXT)
  }
  await setOverwrite(cx, room, cat, subj, o.allow, o.deny, reason)
  for (const ch of copiesOf(cx, room, cat))
    if (!sameOver(cx.sumOf(room).overwrites?.[ch]?.[subj], o))
      await setOverwrite(cx, room, ch, subj, o.allow, o.deny)
}

// A channel's own overwrite; a channel that copied its category's stops copying them.
export async function setChannelOverwrite(
  cx: ServerCtx,
  room: string,
  ch: string,
  subj: string,
  o: OverSum,
  reason?: string
) {
  await setOverwrite(cx, room, ch, subj, o.allow, o.deny, reason)
  const cur = cx.sumOf(room).chcats?.[ch]
  if (cur?.sync)
    await cx.emit(room, 'chcat', () => ({ ...cur.extra, ch, cat: cur.cat, sync: false }))
}

// The channel's overwrites become its category's, and it copies them from then on.
export async function syncChannel(cx: ServerCtx, room: string, ch: string) {
  const cur = cx.sumOf(room).chcats?.[ch]
  const cat = cur?.cat
  if (!cat || !cx.sumOf(room).categories?.[cat])
    throw new ServerError('This channel is not in a category')
  const now = () => cx.sumOf(room).overwrites ?? {}
  const subjects = new Set([...Object.keys(now()[ch] ?? {}), ...Object.keys(now()[cat] ?? {})])
  for (const subj of subjects)
    if (!sameOver(now()[ch]?.[subj], now()[cat]?.[subj]) && !mayWrite(cx.sumOf(room), cx.me, subj))
      throw new ServerError(RANKED_TEXT)
  for (const subj of subjects) {
    const want = now()[cat]?.[subj]
    if (!sameOver(now()[ch]?.[subj], want))
      await setOverwrite(cx, room, ch, subj, want?.allow ?? 0, want?.deny ?? 0)
  }
  await cx.emit(room, 'chcat', () => ({ ...cur?.extra, ch, cat, sync: true }))
}

// A new channel in category `cat`: unless private, it copies the category's overwrites.
export async function addChannelIn(
  cx: ServerCtx,
  room: string,
  name: string,
  cat: string,
  opts: import('./types').NewChannel = {}
) {
  categoryOf(cx, room, cat)
  const sync = !opts.restrictView
  if (sync)
    for (const subj of Object.keys(cx.sumOf(room).overwrites?.[cat] ?? {}))
      if (!mayWrite(cx.sumOf(room), cx.me, subj)) throw new ServerError(RANKED_TEXT)
  const ch = await addChannel(cx, room, name, opts)
  if (sync)
    for (const [subj, o] of Object.entries(cx.sumOf(room).overwrites?.[cat] ?? {}))
      await setOverwrite(cx, room, ch, subj, o.allow, o.deny)
  await cx.emit(room, 'chcat', () => ({ ch, cat, sync }))
  return ch
}

// Who syncing channel `ch` with its category lets see or send there who could not before
// (`r:everyone`, `r:<role>`, `u:<member>`), through the shared rules.
export function syncWidens(cx: ServerCtx, room: string, ch: string): string[] {
  const s = cx.sumOf(room)
  const cat = s.chcats?.[ch]?.cat
  const c = channelOf(s, ch)
  if (!cat || !c) return []
  const rules = rulesOf(s.rules)
  const rows = (o: Record<string, OverSum> | undefined) =>
    Object.entries(o ?? {}).map(([subject, { allow, deny }]) => ({
      subject,
      allow: fromWire(allow, rules),
      deny: fromWire(deny, rules),
      merge: false,
    }))
  const roleBits = Object.fromEntries(
    Object.entries(s.roles).map(([id, r]) => [`r:${id}`, fromWire(r.bits, rules)])
  )
  const members = [
    ...Object.keys(s.overwrites?.[ch] ?? {}),
    ...Object.keys(s.overwrites?.[cat] ?? {}),
  ]
    .filter(subj => subj.startsWith('u:'))
    .map(subj => [subj, (s.members[subj.slice(2)]?.roles ?? []).map(R => `r:${R}`)])
  return widened(
    rows(s.overwrites?.[ch]),
    rows(s.overwrites?.[cat]),
    { subject: `r:${EVERYONE}`, bits: fromWire(s.everyone, rules) },
    roleBits,
    Object.fromEntries(members),
    { restrictView: !!c.restrict_view, restrictSend: !!c.restrict_send, voice: c.kind === 'voice' },
    rules
  )
}
