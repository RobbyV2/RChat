import * as views from './views'
import { fromWire, outranks, widened } from '../../perms'
import {
  SEPARATOR_LABEL_MAX,
  separatorLabel,
  insertPosition,
  roomGroups,
  type PositionedRow,
  type SidebarMove,
} from '../../categories'
import type { CategoryStyle, SeparatorStyle } from '../../types'
import { EVERYONE, rulesOf, tiered } from '../acl/rules'
import {
  CATEGORIES_MAX,
  SEPARATORS_MAX,
  type OverSum,
  type SeparatorSum,
  type Summary,
} from '../acl/summary'
import { AGREED } from '../limits'
import { clip } from '../rate'
import { viewCan } from '../roles'
import { P, channelOf, knownChannel, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { addChannel, lastPlace, setOverwrite } from './emit'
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

// Fields of a newer version without `key`, which this write sets.
const without = (extra: Record<string, unknown> | undefined, key: string) =>
  Object.fromEntries(Object.entries(extra ?? {}).filter(([k]) => k !== key))

const categoryOf = (cx: ServerCtx, room: string, id: string) => {
  const c = cx.sumOf(room).categories?.[id]
  if (!c) throw new ServerError(NO_CATEGORY)
  return c
}

export async function createCategory(cx: ServerCtx, room: string, name: string) {
  const live = Object.values(cx.sumOf(room).categories ?? {})
  if (live.length >= CATEGORIES_MAX)
    throw new ServerError(`A server can have at most ${CATEGORIES_MAX} categories.`)
  const pos = Math.max(-1, ...live.map(c => c.pos)) + 1
  const id = newShortId()
  return cx
    .emit(room, 'category', () => ({
      id,
      name: clip(name.trim(), cx.local.server.nameMax),
      pos,
    }))
    .then(() => id)
}

export interface CategoryPatch {
  name?: string
  pos?: number
  style?: CategoryStyle
}

// A style is written only when it isn't the default, so a write keeps a style this version
// doesn't know (an unknown field) unless it sets one.
export async function editCategory(cx: ServerCtx, room: string, id: string, patch: CategoryPatch) {
  const c = categoryOf(cx, room, id)
  const name = patch.name === undefined ? c.name : clip(patch.name.trim(), cx.local.server.nameMax)
  const style = patch.style ?? c.style
  return cx.emit(room, 'category', () => ({
    ...(patch.style === undefined ? c.extra : without(c.extra, 'style')),
    id,
    name,
    pos: patch.pos ?? c.pos,
    ...(style && style !== 'default' ? { style } : {}),
  }))
}

// Its channels show without a category afterwards.
export async function deleteCategory(cx: ServerCtx, room: string, id: string) {
  const c = categoryOf(cx, room, id)
  return cx.emit(room, 'category', () => ({
    ...c.extra,
    id,
    name: c.name,
    pos: c.pos,
    gone: true,
  }))
}

const NO_SEPARATOR = 'Unknown separator'
const LABEL_TEXT = `A separator label can have at most ${SEPARATOR_LABEL_MAX} characters, without line breaks.`

// The content of a `chsep` write of separator `id`: the fields it has, with those of newer
// versions.
export const separatorContent = (id: string, sep: SeparatorSum) => ({
  ...sep.extra,
  id,
  label: sep.label,
  cat: sep.cat,
  pos: sep.pos,
  ...(sep.style ? { style: sep.style } : {}),
})

const separatorOf = (cx: ServerCtx, room: string, id: string) => {
  const sep = cx.sumOf(room).separators?.[id]
  if (!sep) throw new ServerError(NO_SEPARATOR)
  return sep
}

const labelOf = (raw: string) => {
  const label = separatorLabel(raw)
  if (label === null) throw new ServerError(LABEL_TEXT)
  return label
}

// A separator at the end of category `cat` (null: of the channels without one).
export async function createSeparator(
  cx: ServerCtx,
  room: string,
  label: string,
  style: SeparatorStyle,
  cat: string | null
) {
  const s = cx.sumOf(room)
  if (Object.keys(s.separators ?? {}).length >= SEPARATORS_MAX)
    throw new ServerError(`A server can have at most ${SEPARATORS_MAX} separators.`)
  if (cat !== null) categoryOf(cx, room, cat)
  const text = labelOf(label)
  const id = newShortId()
  return cx
    .emit(room, 'chsep', () => ({
      id,
      label: text,
      style,
      cat,
      pos: lastPlace(s, cx.local.display),
    }))
    .then(() => id)
}

export interface SeparatorPatch {
  label?: string
  style?: SeparatorStyle
  // A new place: a category (null: none) and a place among its channels.
  cat?: string | null
  pos?: number
}

export async function editSeparator(
  cx: ServerCtx,
  room: string,
  id: string,
  patch: SeparatorPatch
) {
  const sep = separatorOf(cx, room, id)
  if (patch.cat) categoryOf(cx, room, patch.cat)
  const next: SeparatorSum = {
    ...sep,
    label: patch.label === undefined ? sep.label : labelOf(patch.label),
    style: patch.style ?? sep.style,
    cat: patch.cat === undefined ? sep.cat : patch.cat,
    pos:
      patch.pos ??
      (patch.cat === undefined ? sep.pos : lastPlace(cx.sumOf(room), cx.local.display)),
  }
  return cx.emit(room, 'chsep', () =>
    separatorContent(
      id,
      patch.style === undefined ? next : { ...next, extra: without(sep.extra, 'style') }
    )
  )
}

export async function deleteSeparator(cx: ServerCtx, room: string, id: string) {
  const sep = separatorOf(cx, room, id)
  return cx.emit(room, 'chsep', () => ({ ...separatorContent(id, sep), gone: true }))
}

// Puts a channel in a category (null: none). A move never changes permissions: the channel stops
// copying a category's overwrites.
export async function placeChannel(cx: ServerCtx, room: string, ch: string, cat: string | null) {
  if (!channelOf(cx.sumOf(room), ch)) throw new ServerError('Unknown channel')
  if (cat !== null) categoryOf(cx, room, cat)
  const cur = cx.sumOf(room).chcats?.[ch]
  return cx.emit(room, 'chcat', () => ({ ...cur?.extra, ch, cat, sync: false }))
}

export function moveInList(cx: ServerCtx, room: string, move: SidebarMove) {
  return cx.locked(room, async () => {
    const view = views.view(cx, room)
    if (!view || !viewCan(view, P.ManageChannels))
      throw new ServerError('You cannot manage channels here.')
    const groups = roomGroups(
      { ...view, channels: view.channels.filter(c => c.kind === 'text' || c.kind === 'voice') },
      true
    )
    const group =
      move.kind === 'category' || move.category === null
        ? null
        : groups.categories.find(g => g.category.id === move.category)
    if (group === undefined) throw new ServerError(NO_CATEGORY)
    const rows: PositionedRow[] =
      move.kind === 'category'
        ? groups.categories.map(({ category }) => ({
            kind: 'category',
            id: category.id,
            pos: category.pos,
          }))
        : (group?.items ?? groups.loose).map(item =>
            item.kind === 'channel'
              ? { kind: 'channel', id: item.channel.id, pos: item.channel.pos }
              : { kind: 'separator', id: item.separator.id, pos: item.separator.pos }
          )
    const source =
      move.kind === 'category'
        ? view.categories
        : move.kind === 'channel'
          ? view.channels
          : view.separators
    const item = source.find(row => row.id === move.key)
    if (!item) throw new ServerError('Unknown list item')
    const rest = rows.filter(row => row.kind !== move.kind || row.id !== move.key)
    const category = move.kind === 'category' ? null : move.category
    const changes = insertPosition(
      rest,
      { kind: move.kind, id: item.id, pos: item.pos },
      move.index
    )
    for (const { kind, id, pos } of changes) {
      const s = cx.sumOf(room)
      if (kind === 'category') {
        const c = categoryOf(cx, room, id)
        if (c.pos !== pos)
          await cx.emitNow(room, 'category', () => ({
            ...c.extra,
            id,
            name: c.name,
            pos,
            ...(c.style && { style: c.style }),
          }))
      } else if (kind === 'separator') {
        const sep = separatorOf(cx, room, id)
        const cat = move.kind === kind && id === move.key ? category : sep.cat
        if (sep.pos !== pos || sep.cat !== cat)
          await cx.emitNow(room, 'chsep', () => ({
            ...separatorContent(id, sep),
            pos,
            cat,
          }))
      } else {
        const ch = channelOf(s, id)
        if (!ch) throw new ServerError('Unknown channel')
        if (ch.pos !== pos)
          await cx.emitNow(room, 'channel', () => ({ ...knownChannel(ch), id, pos }))
        const current = s.chcats?.[id]
        if (id === move.key && kind === move.kind && (current?.cat ?? null) !== category)
          await cx.emitNow(room, 'chcat', () => ({
            ...current?.extra,
            ch: id,
            cat: category,
            sync: false,
          }))
      }
    }
  })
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
  opts: { restrictView?: boolean; kind?: 'text' | 'voice' } = {}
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
