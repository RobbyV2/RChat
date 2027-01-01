import { useLayoutEffect, useRef, useState } from 'react'

// The anchor is an identity, not an offset. Sorting or inserting a new row
// between clicks cannot silently change the starting point of a range.
export interface RowSelection {
  anchor?: string
  keys: ReadonlySet<string>
}

type Modifiers = { shiftKey?: boolean; ctrlKey?: boolean; metaKey?: boolean }

interface RowOrder {
  ids: readonly string[]
  index: ReadonlyMap<string, number>
}

// A menu or drag stays live across renders only while the same rows are eligible in the same order.
export function rowOrder(order: readonly string[], previous?: RowOrder): RowOrder {
  const unchanged = (ids: readonly string[]) =>
    previous && ids.length === previous.ids.length && ids.every((id, i) => previous.ids[i] === id)
  if (previous && unchanged(order)) return previous
  const index = new Map<string, number>()
  for (const id of order) if (!index.has(id)) index.set(id, index.size)
  const ids = [...index.keys()]
  if (previous && ids.length !== order.length && unchanged(ids)) return previous
  return { ids, index }
}

export function selectedRows({ ids, index }: RowOrder, keys: ReadonlySet<string>, limit: number) {
  if (!keys.size) return []
  const positions: number[] = []
  for (const id of keys) {
    const at = index.get(id)
    if (at !== undefined) positions.push(at)
  }
  positions.sort((a, b) => a - b)
  if (positions.length > limit) positions.length = limit
  return positions.map(at => ids[at])
}

export function pickRows(
  order: readonly string[] | RowOrder,
  previous: RowSelection,
  id: string,
  limit: number,
  modifiers: Modifiers = {}
): RowSelection {
  const rows = 'ids' in order ? order : rowOrder(order)
  const { ids, index } = rows
  const at = index.get(id)
  if (at === undefined) return previous
  const start =
    modifiers.shiftKey && previous.anchor !== undefined ? index.get(previous.anchor) : undefined
  const replace = start !== undefined && !modifiers.ctrlKey && !modifiers.metaKey
  const keys = new Set(replace ? [] : selectedRows(rows, previous.keys, previous.keys.size))
  if (start !== undefined) {
    const step = at < start ? -1 : 1
    for (let i = start; keys.size < limit; i += step) {
      keys.add(ids[i])
      if (i === at) break
    }
    return { anchor: previous.anchor, keys }
  }
  if (!keys.delete(id)) {
    if (keys.size >= limit) return previous
    keys.add(id)
  }
  return { anchor: id, keys }
}

export function useRowSelection(order: readonly string[], limit: number, scope = '') {
  const previous = useRef<RowOrder>(undefined)
  const rows = rowOrder(order, previous.current)
  useLayoutEffect(() => {
    previous.current = rows
  }, [rows])
  const { ids, index } = rows
  const [state, set] = useState<RowSelection & { scope: string; explicit?: boolean }>({
    keys: new Set(),
    scope,
  })
  const current = scope === state.scope
  const selected = current ? selectedRows(rows, state.keys, limit) : []
  const keys = new Set(selected)
  const anchor =
    current && state.anchor !== undefined && index.has(state.anchor) ? state.anchor : undefined
  // Forget filtered or removed rows permanently, including when the filter is cleared.
  if (!current || selected.length !== state.keys.size || anchor !== state.anchor)
    set({ scope, keys, anchor, explicit: current && state.explicit })
  const first = ids.slice(0, limit)
  const all = first.length > 0 && first.every(id => keys.has(id))
  const close = () => set({ scope, keys: new Set() })
  const replace = (list: readonly string[]) =>
    set({ scope, keys: new Set(list.slice(0, limit)), anchor: list[0] })
  return {
    ids,
    index,
    keys,
    selected,
    all,
    limit,
    remember: (id: string) => set({ scope, keys, anchor: id }),
    picking: keys.size > 0 || (current && !!state.explicit),
    close,
    replace,
    begin: () => set({ scope, explicit: true, keys: new Set() }),
    selectAll: () => replace(first),
    selectShown: () => (all ? close() : replace(first)),
    toggle: (id: string, event?: Modifiers, start?: string) => {
      set({ scope, ...pickRows(rows, { keys, anchor: anchor ?? start }, id, limit, event) })
    },
  }
}

export type RowPicker = ReturnType<typeof useRowSelection>
