import type { Infer } from '../schema'
import { deck, MAX_CELLS, scene, workbook, type Cell } from './office'
import { mergeText } from './coedit_merge'

export type Sheet = Infer<typeof workbook>
export type Structured = Sheet | Infer<typeof deck> | Infer<typeof scene>
export type LiveValue = string | Structured

// A projected value must match the declared document, even for an empty
// workbook. Never fill in missing keys or allow a partial decode to be saved.
export function documentValue(kind: string, value: unknown): LiveValue | null {
  if (kind === 'text' || kind === 'rich') return typeof value === 'string' ? value : null
  const schema =
    kind === 'sheet' ? workbook : kind === 'slides' ? deck : kind === 'scene' ? scene : null
  const parsed = schema?.parse(value)
  return parsed?.ok ? parsed.value : null
}

export function isSheet(value: LiveValue): value is Sheet {
  return typeof value === 'object' && 'tabs' in value
}

// The schemas construct objects with a fixed key order. Preserve array order,
// including the cell order to which sheet_values binds its results.
export function sameDocument(a: LiveValue, b: LiveValue) {
  return (
    a === b ||
    (typeof a === 'object' && typeof b === 'object' && JSON.stringify(a) === JSON.stringify(b))
  )
}

const byAddress = (cells: Cell[]) => new Map(cells.map(c => [c.at, c.input]))

export function sameSheetLayout(a: LiveValue, b: LiveValue) {
  return (
    isSheet(a) &&
    isSheet(b) &&
    a.tabs.length === b.tabs.length &&
    a.tabs.every((tab, i) => tab.name === b.tabs[i].name)
  )
}

// A conflict may be outside the visible grid or on another slide. Point out
// the first few differences without listing an entire imported workbook.
export function* differences(mine: Structured, saved: Structured) {
  if ('tabs' in mine && 'tabs' in saved) {
    if (!sameSheetLayout(mine, saved)) {
      yield 'Sheet names or order'
      return
    }
    for (const [i, tab] of mine.tabs.entries()) {
      const a = byAddress(tab.cells)
      const b = byAddress(saved.tabs[i].cells)
      for (const at of new Set([...a.keys(), ...b.keys()]))
        if (a.get(at) !== b.get(at)) yield tab.name + '!' + at
    }
  } else if (!('tabs' in mine) && !('tabs' in saved)) {
    const a = 'slides' in mine ? mine.slides : mine.shapes
    const b = 'slides' in saved ? saved.slides : saved.shapes
    for (let i = 0; i < Math.max(a.length, b.length); i++)
      if (JSON.stringify(a[i]) !== JSON.stringify(b[i]))
        yield ('slides' in mine ? 'Slide ' : 'Shape ') + (i + 1)
  }
}

// Reapply edits made while a save was in flight to the server's merged answer.
// A rename, reorder, same-cell disagreement or removal of a tab needs review.
// Slides and shapes don't have stable IDs, so don't match them by array index.
function mergeCells(base: Sheet, local: Sheet, remote: Sheet): Sheet | null {
  if (!sameSheetLayout(base, local) || !sameSheetLayout(base, remote)) return null
  const tabs = []
  let size = 0
  for (const [i, tab] of base.tabs.entries()) {
    const before = byAddress(tab.cells)
    const mine = byAddress(local.tabs[i].cells)
    const next = byAddress(remote.tabs[i].cells)
    for (const at of new Set([...before.keys(), ...mine.keys()])) {
      const old = before.get(at)
      const input = mine.get(at)
      if (old === input || next.get(at) === input) continue
      if (next.get(at) !== old) return null
      if (input === undefined) next.delete(at)
      else next.set(at, input)
    }
    size += next.size
    if (size > MAX_CELLS) return null
    tabs.push({ name: tab.name, cells: Array.from(next, ([at, input]) => ({ at, input })) })
  }
  return { tabs }
}

// Don't issue a stale write if we can already see a collision. Otherwise
// the server checks the authenticated original and the identity of every
// changed slide or shape. No client-side index matching can authorize a save.
export function canRequestMerge(base: Structured, local: LiveValue, remote: LiveValue) {
  if (typeof local === 'string' || typeof remote === 'string') return false
  if ('tabs' in base && 'tabs' in local && 'tabs' in remote)
    return mergeCells(base, local, remote) !== null
  const clash = (before: string | number, mine: string | number, theirs: string | number) =>
    mine !== before && theirs !== before && mine !== theirs
  if ('slides' in base && 'slides' in local && 'slides' in remote)
    return (
      base.slides.length === local.slides.length &&
      base.slides.length === remote.slides.length &&
      base.slides.every((s, i) => {
        const a = local.slides[i]
        const b = remote.slides[i]
        return !clash(s.title, a.title, b.title) && !clash(s.body, a.body, b.body)
      })
    )
  if ('shapes' in base && 'shapes' in local && 'shapes' in remote)
    return (
      base.shapes.length === local.shapes.length &&
      base.shapes.length === remote.shapes.length &&
      base.shapes.every((s, i) => {
        const a = local.shapes[i]
        const b = remote.shapes[i]
        return (
          s.kind === a.kind &&
          s.kind === b.kind &&
          !clash(s.text, a.text, b.text) &&
          !clash(s.x, a.x, b.x) &&
          !clash(s.y, a.y, b.y)
        )
      })
    )
  return false
}

export function mergeDocument(
  base: LiveValue,
  local: LiveValue,
  remote: LiveValue
): LiveValue | null {
  if (sameDocument(local, base) || sameDocument(local, remote)) return remote
  if (sameDocument(remote, base)) return local
  if (typeof base === 'string' && typeof local === 'string' && typeof remote === 'string')
    return mergeText(base, local, remote)
  return isSheet(base) && isSheet(local) && isSheet(remote) ? mergeCells(base, local, remote) : null
}
