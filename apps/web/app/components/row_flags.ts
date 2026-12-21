'use client'

import { useMemo } from 'react'
import type { Live } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import type { RowsState } from '../lib/place/rows'
import type { Message } from '../lib/types'
import { usePeerTimeoutEnds } from './timeout_dialog'

// What the rows of a list may do right now: `of(m)` gives a row's flags (`root`: the row heads
// the open thread), following the reader's timeout as it runs out.
export function useRowFlags(rows: Live<RowsState>) {
  const state = useLive(rows)
  const timedOut = usePeerTimeoutEnds(state.until ?? undefined) !== null
  return useMemo(() => {
    // The message list asks for every row's flags on each parent render. Keep the values for
    // this RowsState snapshot so unrelated updates do not repeat permission and mention work.
    // Thread roots have a distinct input, so they deliberately bypass this cache.
    const cached = new WeakMap<Message, ReturnType<RowsState['of']>>()
    return {
      acts: state.acts,
      timedOut,
      // Whether the reader may change the list's pins now.
      mayPin: state.pins && !timedOut,
      of: (m: Message, root = false) => {
        // Encrypted access and presence choices are live store fields outside the RowsState
        // parts. Keep those rows fresh until their surrounding live value includes them.
        if (root || m.e2ee || m.group_mentions?.length) return state.of(m, { timedOut, root })
        const prior = cached.get(m)
        if (prior) return prior
        const next = state.of(m, { timedOut, root })
        cached.set(m, next)
        return next
      },
    }
  }, [state, timedOut])
}
