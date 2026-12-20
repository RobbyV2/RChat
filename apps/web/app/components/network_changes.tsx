'use client'

import { useEffect } from 'react'
import { webProxy } from '../lib/net/browser'

// A different tab may still be using a direct call or file connection.
export function NetworkChanges() {
  useEffect(() => {
    const initial = webProxy.read()
    const sync = () => {
      if (initial !== webProxy.read()) window.location.reload()
    }
    const changed = (event: StorageEvent) => {
      if (event.key === webProxy.key() || event.key === null) sync()
    }
    window.addEventListener('storage', changed)
    window.addEventListener('pageshow', sync)
    return () => {
      window.removeEventListener('storage', changed)
      window.removeEventListener('pageshow', sync)
    }
  }, [])
  return null
}
