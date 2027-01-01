// What the keys do on a message that has the keyboard focus: they move the focus along the
// list, run the message's actions, and go back to the message box.

type Press = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'> & {
  repeat?: boolean
}

// Where the focus goes from a message.
export const ROW_MOVES = ['up', 'down', 'first', 'last', 'pageUp', 'pageDown'] as const
export type RowMove = (typeof ROW_MOVES)[number]

// What a key asks of the focused message.
export type RowKeyAct =
  | { kind: 'move'; to: RowMove }
  | { kind: 'edit' | 'reply' | 'forward' | 'thread' | 'pin' | 'react' | 'unread' | 'menu' }
  // Whether the confirmation is skipped, as Shift on the delete button skips it.
  | { kind: 'delete'; skipConfirm: boolean }
  | { kind: 'copy' | 'leave' }

const MOVES: Record<string, RowMove> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  Home: 'first',
  End: 'last',
  PageUp: 'pageUp',
  PageDown: 'pageDown',
}

const LETTERS: Record<string, 'edit' | 'reply' | 'forward' | 'thread' | 'pin' | 'react'> = {
  e: 'edit',
  r: 'reply',
  f: 'forward',
  t: 'thread',
  p: 'pin',
  '+': 'react',
  '=': 'react',
}

// The act of a key pressed on a focused message; null for a key that is not the list's.
export const rowKeyAct = (e: Press): RowKeyAct | null => {
  const mod = e.ctrlKey || e.metaKey
  if (e.key === 'Enter' && e.altKey && !mod && !e.shiftKey) return { kind: 'unread' }
  if (mod && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'c') return { kind: 'copy' }
  if (mod || e.altKey) return null
  if (e.key === 'Backspace' || e.key === 'Delete')
    return e.repeat ? null : { kind: 'delete', skipConfirm: e.shiftKey }
  // Shift+F10 opens a menu wherever the menu key does.
  if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) return { kind: 'menu' }
  // The plus key is typed with Shift on most layouts.
  if (e.shiftKey && e.key !== '+') return null
  if (e.key === 'Enter') return { kind: 'menu' }
  if (e.key === 'Escape') return { kind: 'leave' }
  const move = MOVES[e.key]
  if (move) return { kind: 'move', to: move }
  const act = LETTERS[e.key.toLowerCase()]
  return act ? { kind: act } : null
}

// The row the focus moves to from `at` (an index into `count` rows); `page` rows make a page.
// The ends hold: a move past one stays on it.
export const rowAfter = (at: number, count: number, to: RowMove, page: number): number => {
  if (count <= 0) return -1
  const step = Math.max(1, page)
  const next =
    to === 'up'
      ? at - 1
      : to === 'down'
        ? at + 1
        : to === 'first'
          ? 0
          : to === 'last'
            ? count - 1
            : to === 'pageUp'
              ? at - step
              : at + step
  return Math.min(count - 1, Math.max(0, next))
}
