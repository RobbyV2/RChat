import { createStore } from 'zustand/vanilla'

export interface ActionToast {
  id: number
  text: string
  kind: 'ok' | 'fail'
}

// Feedback for actions taken in this window, including actions on a signed-out page.
export function createActionToasts() {
  const store = createStore<readonly ActionToast[]>(() => [])
  let sequence = 0
  const add = (kind: ActionToast['kind'], text: string) => {
    const item = { id: ++sequence, kind, text }
    store.setState(current => [item, ...current.slice(0, 2)], true)
  }
  return {
    store,
    ok: (text: string) => add('ok', text),
    fail: (text: string) => add('fail', text),
    dismiss: (id: number) => store.setState(current => current.filter(t => t.id !== id), true),
  }
}
