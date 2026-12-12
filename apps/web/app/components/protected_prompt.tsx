'use client'

import { useSyncExternalStore, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

interface Question {
  readonly signal: AbortSignal
  cancel(): void
}

// Only the host's own constructed stylesheets enter the closed root. A prompt
// cannot be replaced while a person is reading it or reaching for a button.
export function protectedPrompts<Q extends Question>(sheets: readonly CSSStyleSheet[]) {
  if (!sheets.length) throw new Error('The permission screen needs the host styles.')
  const element = document.createElement('div')
  const root = element.attachShadow({ mode: 'closed' })
  root.adoptedStyleSheets = [...sheets]
  element.id = 'rc-protected'
  document.body.append(element)
  let current: Q | null = null
  const listeners = new Set<() => void>()
  const emit = () => listeners.forEach(listener => listener())
  const read = () => current
  const subscribe = (listener: () => void) => {
    listeners.add(listener)
    return () => {
      listeners.delete(listener)
      queueMicrotask(() => {
        if (!listeners.size) current?.cancel()
      })
    }
  }
  let closed = false
  return {
    present(question: Q) {
      if (question.signal.aborted) return
      if (closed || current || !element.isConnected || !listeners.size) return question.cancel()
      current = question
      question.signal.addEventListener(
        'abort',
        () => {
          if (current !== question) return
          current = null
          emit()
        },
        { once: true }
      )
      emit()
    },
    Screen({ children }: { children: (q: Q) => ReactNode }) {
      const question = useSyncExternalStore(subscribe, read, () => null)
      return question ? createPortal(children(question), root) : null
    },
    dispose() {
      closed = true
      current?.cancel()
      element.remove()
    },
  }
}
