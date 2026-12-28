'use client'

import { useEffect, useState } from 'react'
import { displayVars, themeVars, zoomKey } from '../lib/display'
import { isDisplayKey, useDisplay } from '../lib/display_store'
import { isApple } from '../lib/shortcuts'
import type { Theme } from '../lib/types'
import { DEFAULT_THEME, themeOrDefault } from '../lib/theme/defaults'

const themeOf = () => themeOrDefault(document.documentElement.dataset.theme)

// The theme this page shows, followed as it changes.
function usePageTheme() {
  const [theme, setTheme] = useState<Theme>(DEFAULT_THEME)
  useEffect(() => {
    setTheme(themeOf())
    const seen = new MutationObserver(() => setTheme(themeOf()))
    seen.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
    return () => seen.disconnect()
  }, [])
  return theme
}

// Puts this device's display record on the page: zoom, message text and spacing, link
// underlines and saturated colors, and the zoom keys.
export function DisplayHost() {
  const display = useDisplay(s => s.display)
  const loaded = useDisplay(s => s.loaded)
  const theme = usePageTheme()

  useEffect(() => {
    useDisplay.getState().load()
    const onStorage = (e: StorageEvent) => {
      if (isDisplayKey(e.key)) useDisplay.getState().load()
    }
    const onKey = (e: KeyboardEvent) => {
      const step = zoomKey(e, isApple())
      if (step === null || e.isComposing) return
      e.preventDefault()
      useDisplay.getState().zoom(step)
    }
    window.addEventListener('storage', onStorage)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('storage', onStorage)
      window.removeEventListener('keydown', onKey)
    }
  }, [])

  useEffect(() => {
    if (!loaded) return
    const root = document.documentElement
    const vars = {
      ...displayVars(display),
      ...themeVars(theme, display),
    }
    for (const [name, value] of Object.entries(vars)) root.style.setProperty(name, value)
    root.dataset.links = display.underline ? 'underline' : 'plain'
    return () => {
      for (const name of Object.keys(vars)) root.style.removeProperty(name)
    }
  }, [display, loaded, theme])

  return null
}
