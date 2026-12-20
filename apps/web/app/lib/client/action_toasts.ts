import type { Feedback } from '../actions/types'
import { createStore } from 'zustand/vanilla'

export interface ActionToast {
  id: number
  text: string
  feedback?: Feedback
  kind: 'ok' | 'fail'
}

// Feedback for actions taken in this window, including actions on a signed-out page.
export function createActionToasts() {
  const store = createStore<readonly ActionToast[]>(() => [])
  let sequence = 0
  const clean = new Map<number, () => void>()
  const forget = (id: number) => {
    clean.get(id)?.()
    clean.delete(id)
  }
  const dismiss = (id: number) => {
    forget(id)
    store.setState(current => current.filter(t => t.id !== id), true)
  }
  const add = (
    kind: ActionToast['kind'],
    text: string,
    feedback?: Feedback,
    session?: AbortSignal
  ) => {
    const item = { id: ++sequence, kind, text, ...(feedback ? { feedback } : {}) }
    const close = () => dismiss(item.id)
    if (session?.aborted) return close
    if (session) {
      session.addEventListener('abort', close, { once: true })
      clean.set(item.id, () => session.removeEventListener('abort', close))
    }
    for (const stale of store.getState().slice(2)) forget(stale.id)
    store.setState(current => [item, ...current.slice(0, 2)], true)
    return close
  }
  return {
    store,
    feedback: (result: Feedback, session?: AbortSignal) =>
      add(result.kind === 'error' ? 'fail' : 'ok', result.text, result, session),
    ok: (text: string) => void add('ok', text),
    fail: (text: string) => void add('fail', text),
    dismiss,
  }
}
