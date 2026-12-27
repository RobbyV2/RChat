'use client'

import { useEffect, useRef } from 'react'
import { randomHex } from '../../lib/bytes'
import { accountHistoryState } from '../../lib/client/account_paths'
import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { parseHomePath } from '../../lib/view'

// A browser entry records only a local panel token and its depth. A new
// session cannot resurrect a reader, private recipients, or a compose intent.
export function paneDepth(state: unknown, key: string) {
  const entry = (state as { rchatLetterPane?: { key?: unknown; depth?: unknown } } | null)
    ?.rchatLetterPane
  return entry?.key === key && (entry.depth === 0 || entry.depth === 1 || entry.depth === 2)
    ? entry.depth
    : null
}

export function useMailBack(expanded: boolean, depth: number, back: () => void) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const current = useRef({ depth, back })
  const history = useRef<{ sync: () => void } | null>(null)
  useEffect(() => {
    current.current = { depth, back }
  })
  useEffect(() => {
    if (!expanded || typeof window === 'undefined') return
    const key = randomHex(12)
    const route = window.location.pathname
    const active = () =>
      !session.aborted &&
      account.lifetime.sessionMark() === session &&
      client.ownsHistoryEntry(account) &&
      parseHomePath(route) === 'letters' &&
      window.location.pathname === route &&
      account.store.getState().lettersOpen
    const browser = window.history
    const entry = (depth: number) => ({
      ...accountHistoryState(account, browser.state),
      rchatLetterPane: { key, depth },
    })
    let moving = false
    const sync = () => {
      if (!active() || moving) return
      const desired = current.current.depth
      let level = paneDepth(browser.state, key)
      if (level === null) {
        if (!desired) return
        browser.replaceState(entry(0), '')
        level = 0
      }
      if (level > desired) {
        moving = true
        browser.go(desired - level)
      } else {
        while (level < desired) browser.pushState(entry(++level), '')
      }
    }
    const pop = (event: PopStateEvent) => {
      if (!active()) return
      const level = paneDepth(event.state, key)
      if (level === null) return
      if (moving) {
        moving = false
        sync()
        return
      }
      if (level < current.current.depth) {
        current.current.back()
        // Close may be refused by a busy composer, unsaved edits, or a
        // confirmation. Restore the step only if the pane is still open.
        cancel?.()
        cancel = account.time.frame(sync)
      } else if (level > current.current.depth) {
        // Forward must not replay a private draft after it was discarded.
        browser.replaceState(entry(current.current.depth), '')
      }
    }
    let cancel: (() => void) | undefined
    history.current = { sync }
    window.addEventListener('popstate', pop)
    return () => {
      cancel?.()
      history.current = null
      window.removeEventListener('popstate', pop)
    }
  }, [account, expanded, session])
  useEffect(() => history.current?.sync(), [account, depth, expanded, session])
}
