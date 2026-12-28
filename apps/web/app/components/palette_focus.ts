'use client'

import { useLayoutEffect, useRef } from 'react'
import { scrollToShow } from '../lib/autocomplete'

// Only move the palette's own scroll pane. The panel may still be sliding or
// scaling into place, so a viewport-relative scroll can move the layer behind it.
export function showInPalette(list: HTMLElement | null, target: HTMLElement, byKey = false) {
  if (!list) return
  // On short and touch screens the editor and results share one pane. Only
  // deliberate keyboard navigation may scroll the editor out of view.
  const pane = byKey && list.scrollHeight <= list.clientHeight ? list.parentElement : list
  if (!pane || pane.scrollHeight <= pane.clientHeight) return
  const box = pane.getBoundingClientRect()
  if (!box.height) return
  const row = target.getBoundingClientRect()
  const top = pane.scrollTop + (row.top - box.top) * (pane.clientHeight / box.height)
  const height = Math.min(target.offsetHeight, pane.clientHeight)
  pane.scrollTop = scrollToShow(top, height, pane.scrollTop, pane.clientHeight)
}

export function usePaletteEditor(text: string, optionId: string | undefined) {
  const input = useRef<HTMLInputElement>(null)
  const results = useRef<HTMLElement>(null)

  useLayoutEffect(() => input.current?.focus({ preventScroll: true }), [])
  useLayoutEffect(() => {
    const list = results.current
    if (!list) return
    list.scrollTop = 0
    if (input.current) showInPalette(list.parentElement, input.current)
  }, [text])
  useLayoutEffect(() => {
    const row = optionId && document.getElementById(optionId)
    if (row) showInPalette(results.current, row)
  }, [optionId, text])

  const navigate = (id: string) => {
    const row = document.getElementById(id)
    if (row) showInPalette(results.current, row, true)
  }
  return { input, results, navigate }
}
