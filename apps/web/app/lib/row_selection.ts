import { useState } from 'react'

// The anchor is an identity, not an offset. Sorting or inserting a new row
// between clicks cannot silently change the starting point of a range.
export interface RowSelection {
  anchor?: string
  keys: ReadonlySet<string>
}

type Modifiers = { shiftKey?: boolean; ctrlKey?: boolean; metaKey?: boolean }

export function pickRows(
  order: readonly string[],
  previous: RowSelection,
  id: string,
  limit: number,
  modifiers: Modifiers = {}
): RowSelection {
  const at = order.indexOf(id)
  if (at < 0) return previous
  const keys = new Set(order.filter(key => previous.keys.has(key)))
  const start = previous.anchor === undefined ? -1 : order.indexOf(previous.anchor)
  if (modifiers.shiftKey && start >= 0) {
    if (!modifiers.ctrlKey && !modifiers.metaKey) keys.clear()
    const step = at < start ? -1 : 1
    for (let i = start; keys.size < limit; i += step) {
      keys.add(order[i])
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
  const ids = [...new Set(order)]
  const [state, set] = useState<RowSelection & { scope: string; explicit?: boolean }>({
    keys: new Set(),
    scope,
  })
  const current = scope === state.scope
  const selected = current ? ids.filter(id => state.keys.has(id)).slice(0, limit) : []
  const keys = new Set(selected)
  const anchor =
    current && state.anchor !== undefined && ids.includes(state.anchor) ? state.anchor : undefined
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
      set({ scope, ...pickRows(ids, { keys, anchor: anchor ?? start }, id, limit, event) })
    },
  }
}

export type RowPicker = ReturnType<typeof useRowSelection>
