// A message's row as its menu acts on it, on a hosted server or DM or in a P2P room or
// conversation: what the row may do there (`row`) and how each of its rows is carried out.

import type { RowFlags } from '../place/rows'
import type { Message } from '../types'

export interface MessageAt {
  m: Message
  row: RowFlags
  // What Copy Message ID copies.
  id: string
  // The text Copy Text copies; null without any.
  text: string | null
  // Whether its timestamp and the like may be copied (a notice offers only its id).
  copies: boolean
  pinned: boolean
  published: boolean
  reply(): void
  edit(): void
  editAutomation: (() => void) | null
  setPreviewsHidden(hidden: boolean): void
  // A forwarded copy's original, and the server it is in, where they can be opened.
  openOriginal: (() => void) | null
  openSource: (() => void) | null
  thread(): void
  publish: ((on: boolean) => void) | null
  markUnread: (() => void) | null
  pin(on: boolean): void
  select: (() => void) | null
  remove(): void
  report: (() => void) | null
  pauseGuest: (() => void) | null
  poll: {
    voters: (() => void) | null
    close: (() => void) | null
    reopen: (() => void) | null
  }
}
