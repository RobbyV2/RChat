// The message that holds the keyboard focus in a list. One row is the list's tab stop (the row
// focused last, else the newest), so Tab enters the list once and the arrow keys move along it.

import { rowAfter, type RowMove } from './row_keys'

const LIST = '[data-message-list]'
const ROW = '[data-row-focus]'
const STOP = `${ROW}[tabindex="0"]`

const rowsOf = (list: Element) => [...list.querySelectorAll<HTMLElement>(ROW)]

// Makes `row`, which takes the keyboard focus, the one tab stop of its list, until another row
// takes the focus.
export const holdTabStop = (row: HTMLElement) => {
  const list = row.closest<HTMLElement>(LIST)
  if (!list) return
  for (const other of list.querySelectorAll<HTMLElement>(STOP))
    if (other !== row) other.tabIndex = -1
  row.tabIndex = 0
  list.dataset.rowChosen = ''
  list.dataset.rowHeld = ''
}

// The focus left the rows of the list of `row` for something else.
export const releaseRowFocus = (row: HTMLElement) => {
  const list = row.closest<HTMLElement>(LIST)
  if (list) delete list.dataset.rowHeld
}

// Keeps one tab stop in `list`. A row that took the focus keeps it; before any did, it is the
// newest row. When the row that had it is gone (a deleted message), the row in its place takes
// it, and the keyboard focus with it when the gone row held that.
export const keepTabStop = (list: HTMLElement, page: Document = document) => {
  const rows = rowsOf(list)
  const newest = rows.length - 1
  const at = rows.findIndex(row => row.tabIndex === 0)
  const chosen = list.dataset.rowChosen !== undefined
  if (at >= 0 && (chosen || at === newest)) {
    list.dataset.rowStop = String(at)
    return
  }
  if (newest < 0) return
  if (at >= 0) rows[at].tabIndex = -1
  const was = Number(list.dataset.rowStop ?? Number.NaN)
  const to = chosen && Number.isInteger(was) ? Math.min(was, newest) : newest
  rows[to].tabIndex = 0
  list.dataset.rowStop = String(to)
  const lost = !page.activeElement || page.activeElement === page.body
  if (at < 0 && list.dataset.rowHeld !== undefined && lost) rows[to].focus({ preventScroll: true })
}

// Rows of the height of `row` that fit the scroller of `list`: a page.
const pageOf = (list: Element, row: HTMLElement) => {
  const shown = list.parentElement?.closest<HTMLElement>('[data-message-scroll]')?.clientHeight ?? 0
  return Math.max(1, Math.floor(shown / Math.max(1, row.offsetHeight)) - 1)
}

// Moves the focus from `row` along its list.
export const moveRowFocus = (row: HTMLElement, to: RowMove) => {
  const list = row.closest(LIST)
  if (!list) return
  const rows = rowsOf(list)
  const page = to === 'pageUp' || to === 'pageDown' ? pageOf(list, row) : 1
  const next = rows[rowAfter(rows.indexOf(row), rows.length, to, page)]
  if (!next || next === row) return
  next.focus({ preventScroll: true })
  next.scrollIntoView({ block: 'nearest' })
}

// Puts the focus in the message box of the conversation `row` is in.
export const focusComposerOf = (row: HTMLElement) => {
  for (let at = row.parentElement; at; at = at.parentElement) {
    const field = at.querySelector<HTMLElement>('textarea[data-composer]')
    if (field) {
      field.focus()
      return
    }
  }
}

// Puts the focus on the tab stop of the conversation on screen, or on its pane without one.
export const focusMessages = (page: Document = document) => {
  const shown = (el: HTMLElement) => el.getClientRects().length > 0
  const stop = [...page.querySelectorAll<HTMLElement>(`${LIST} ${STOP}`)].find(shown)
  const pane = stop ?? [...page.querySelectorAll<HTMLElement>('main')].find(shown)
  if (!pane) return
  if (!stop) pane.tabIndex = -1
  pane.focus()
}
