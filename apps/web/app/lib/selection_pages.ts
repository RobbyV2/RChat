import { refusalOf } from './api_errors'
import { operation, sendTo } from './asks'
import { ops } from './api/gen'
import type { AccountSession } from './client/session'
import type { Time } from './clock'
import { isSelected, type Selection } from './selection'
import { Ended } from './slices/ctx'
import type { Message } from './types'

export const EXPORT_PAGE = 100
export const EXPORT_MAX = 100_000
export const exportBackoff = { ms: 1000 }

function wait(clock: Time, ms: number, signal: AbortSignal) {
  if (ms <= 0) return
  signal.throwIfAborted()
  return new Promise<void>((resolve, reject) => {
    const abort = () => {
      cancel()
      reject(signal.reason)
    }
    const cancel = clock.after(ms, () => {
      signal.removeEventListener('abort', abort)
      resolve()
    })
    signal.addEventListener('abort', abort, { once: true })
  })
}

export function samePicks(a: Selection, b: Selection | null) {
  return (
    b !== null &&
    a.scope === b.scope &&
    a.all === b.all &&
    a.ids === b.ids &&
    a.authors === b.authors &&
    a.except === b.except
  )
}

// Only a hosted selection can open a history request. Never infer a DM from an unknown key.
function history(scope: string) {
  const match = /^([ctd])([1-9]\d*)$/.exec(scope)
  if (!match || !Number.isSafeInteger(Number(match[2]))) throw new Error('Invalid selection')
  const kind = match[1]
  const id = Number(match[2])
  const op =
    kind === 'c' ? ops.channel_messages : kind === 'd' ? ops.dm_messages : ops.thread_messages
  const matches = (row: Message) =>
    kind === 't'
      ? row.thread_root_id === id
      : row.thread_root_id === null &&
        (kind === 'd'
          ? row.dm_id === id && row.channel_id === null
          : row.channel_id === id && row.dm_id === null)
  return { id, op, matches }
}

export async function* selectedPages(
  account: AccountSession,
  selection: Selection,
  visible: () => boolean,
  cancel?: AbortSignal
) {
  const { id, op, matches } = history(selection.scope)
  const mark = account.lifetime.sessionMark()
  const signal = cancel ? AbortSignal.any([mark, cancel]) : mark
  const origin = account.conn.origin
  const username = account.store.getState().me?.username
  const check = () => {
    const s = account.store.getState()
    if (
      signal.aborted ||
      !username ||
      s.guest ||
      origin !== account.conn.origin ||
      username !== s.me?.username ||
      !samePicks(selection, s.selection) ||
      !visible()
    )
      throw new Ended('The selection changed')
  }
  let after = 0
  let scanned = 0
  for (;;) {
    const query = { after, limit: EXPORT_PAGE }
    let page: Message[]
    for (let tries = 0; ; tries++) {
      check()
      try {
        page = await sendTo(account, operation(op, { path: { id }, query, signal }))
        break
      } catch (error) {
        check()
        const { status, retryAfter } = refusalOf(error)
        if (status !== 429 || tries >= 5 || (retryAfter ?? 0) > 60) throw error
        await wait(
          account.time,
          retryAfter ? retryAfter * 1000 : exportBackoff.ms * 2 ** tries,
          signal
        )
      }
    }
    check()
    if (page.length > EXPORT_PAGE) throw new Error('History page is too large')
    for (const row of page) {
      if (!Number.isSafeInteger(row.id) || row.id <= after || !matches(row))
        throw new Error('History changed. Try the export again.')
      after = row.id
    }
    scanned += page.length
    if (scanned > EXPORT_MAX) throw new Error('Select a smaller range of messages.')
    yield page.filter(row => isSelected(selection, row))
    if (page.length < EXPORT_PAGE) return
    await wait(account.time, 1000, signal)
  }
}
