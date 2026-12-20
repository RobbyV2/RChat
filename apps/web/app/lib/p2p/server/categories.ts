import * as views from './views'
import { CANT_TEXT } from '../flows'
import { SEPARATOR_LABEL_MAX, type SidebarMove } from '../../categories'
import { answer, core } from '../core_load'
import type { CategoryStyle, SeparatorStyle } from '../../types'
import { CATEGORIES_MAX, SEPARATORS_MAX, toStored, type OverSum } from '../acl/summary'
import { viewCan } from '../roles'
import { P, channelOf, channelsOf, rankOf } from '../state'
import type { ServerCtx } from './context'
import { channelRequest } from './emit'
import { ServerError, newShortId, type NewChannel } from './types'

// Categories of a room (`category`, one register per id), the category of each channel
// (`chcat`, one per channel) and the separators of its channel list (`chsep`, one register per
// id). Every write starts from the current content, so fields of newer versions stay.

const NO_CATEGORY = 'Unknown category'
const RANKED_TEXT = "You can't copy the rules of a role or member ranked above you."
const FULL_TEXT = 'A channel synced with this category has no room for another rule.'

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

type Target =
  | { op: 'category'; cat: string; subj: string; rule: OverSum; reason?: string }
  | { op: 'direct'; ch: string; subj: string; rule: OverSum; reason?: string }
  | { op: 'create'; ch: string; cat: string; name: string; opts: NewChannel }
  | { op: 'sync'; ch: string }
  | { op: 'widen'; ch: string }

const errors = {
  missing: NO_CATEGORY,
  channel: messages.channel,
  permission: CANT_TEXT,
  notPlaced: 'This channel is not in a category',
  ranked: RANKED_TEXT,
  full: FULL_TEXT,
}

// The rule lists are ordered. Project only members named in either list, and
// only the one changed subject of each channel that might be a category copy.
function permissionFacts(cx: ServerCtx, room: string, request: Target) {
  const s = cx.sumOf(room)
  const ch = 'ch' in request ? request.ch : undefined
  const placement = ch ? s.chcats?.[ch] : undefined
  const cat = 'cat' in request ? request.cat : placement?.cat
  const before = ch ? Object.entries(s.overwrites?.[ch] ?? {}) : []
  const after = cat ? Object.entries(s.overwrites?.[cat] ?? {}) : []
  const people = Object.fromEntries(
    [...before, ...after].flatMap(([subject]) => {
      if (!subject.startsWith('u:')) return []
      const m = s.members[subject.slice(2)]
      return m ? [[subject, { m: m.m, rank: toStored(m.rank), roles: m.roles }]] : []
    })
  )
  const copies =
    request.op !== 'category'
      ? []
      : Object.entries(s.chcats ?? {}).map(([id, c]) => {
          const rules = s.overwrites?.[id] ?? {}
          return {
            id,
            cat: c.cat,
            sync: c.sync,
            live: !!channelOf(s, id),
            count: Object.keys(rules).length,
            rule: rules[request.subj],
          }
        })
  const roles = Object.fromEntries(
    Object.entries(s.roles).map(([id, r]) => [id, { pos: r.pos, bits: r.bits }])
  )
  return JSON.stringify({
    nameMax: cx.local.server.nameMax,
    rules: s.rules,
    owner: s.owners.includes(cx.me),
    rank: toStored(rankOf(s, cx.me)),
    everyone: s.everyone,
    roles,
    people,
    placement,
    copies,
    before,
    after,
    channel: ch ? s.channels[ch] : undefined,
    category: cat && s.categories?.[cat] ? cat : undefined,
  })
}

function applyPermissions(cx: ServerCtx, room: string, request: Exclude<Target, { op: 'widen' }>) {
  return cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    const action =
      request.op === 'create'
        ? {
            op: 'create',
            channel: channelRequest(cx, cx.sumOf(room), request.ch, request.name, request.opts),
          }
        : request
    const result = answer<
      { Ok: { kind: string; body: Record<string, unknown> }[] } | { Err: keyof typeof errors }
    >(core().serverPermissions(JSON.stringify(action), permissionFacts(cx, room, request)))
    if ('Err' in result) throw new ServerError(errors[result.Err])
    for (const { kind, body } of result.Ok) await cx.emitNow(room, kind, () => body)
  })
}

export function setCategoryOverwrite(
  cx: ServerCtx,
  room: string,
  cat: string,
  subj: string,
  rule: OverSum,
  reason?: string
) {
  return applyPermissions(cx, room, { op: 'category', cat, subj, rule, reason })
}

export function setChannelOverwrite(
  cx: ServerCtx,
  room: string,
  ch: string,
  subj: string,
  rule: OverSum,
  reason?: string
) {
  return applyPermissions(cx, room, { op: 'direct', ch, subj, rule, reason })
}

export function syncChannel(cx: ServerCtx, room: string, ch: string) {
  return applyPermissions(cx, room, { op: 'sync', ch })
}

export async function addChannelIn(
  cx: ServerCtx,
  room: string,
  name: string,
  cat: string,
  opts: NewChannel = {}
) {
  const ch = newShortId()
  await applyPermissions(cx, room, { op: 'create', ch, cat, name, opts })
  return ch
}

export function syncWidens(cx: ServerCtx, room: string, ch: string): string[] {
  return answer<string[]>(
    core().serverPermissions(undefined, permissionFacts(cx, room, { op: 'widen', ch }))
  )
}
