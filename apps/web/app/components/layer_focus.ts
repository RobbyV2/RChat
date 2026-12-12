'use client'

import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { keepTabInside, layerAbove, restoreLayerFocus } from '../lib/layer_focus'

interface FocusOptions {
  active?: boolean
  // Bare layouts pick a specific entry point themselves.
  takeFocus?: boolean
  trap?: boolean
  opener?: HTMLElement | null
  fallback?: () => Element | null
  avoidEditor?: boolean
}

// Read the opener before any descendant can autofocus. The same panel can become a sheet
// or a floating dialog without losing its focus or returning to the opener in between.
export function useLayerFocus(
  ref: RefObject<HTMLElement | null>,
  {
    active = true,
    takeFocus = true,
    trap = true,
    opener,
    avoidEditor = false,
    fallback,
  }: FocusOptions = {}
) {
  const [before] = useState(() => (typeof document === 'undefined' ? null : document.activeElement))
  const generation = useRef(0)
  const restore = useRef({ avoidEditor, fallback })
  useLayoutEffect(() => {
    restore.current = { avoidEditor, fallback }
  }, [avoidEditor, fallback])

  useLayoutEffect(() => {
    const panel = ref.current
    if (!panel || !active || !trap) return
    const tab = (event: KeyboardEvent) => {
      if (event.key === 'Tab' && !event.isComposing && !layerAbove(panel))
        keepTabInside(panel, event)
    }
    window.addEventListener('keydown', tab)
    return () => window.removeEventListener('keydown', tab)
  }, [active, trap, ref])

  useLayoutEffect(() => {
    if (!active) return
    const mine = ++generation.current
    return () => {
      queueMicrotask(() => {
        if (generation.current !== mine) return
        const { avoidEditor, fallback } = restore.current
        restoreLayerFocus(opener ?? before, avoidEditor, fallback)
      })
    }
  }, [active, before, opener])

  useEffect(() => {
    const panel = ref.current
    if (!takeFocus || !active || !panel || layerAbove(panel)) return
    if (!panel.contains(document.activeElement)) panel.focus({ preventScroll: true })
  }, [active, takeFocus, ref])
}
