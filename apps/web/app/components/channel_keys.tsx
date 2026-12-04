'use client'

import { useEffect } from 'react'
import { useAccount } from '../lib/client/react'
import { channelAfter, channelMove, shortcutsKey } from '../lib/nav_keys'
import type { Channels } from '../lib/place/channels'
import { closePanels } from './ui'

const inDialog = () => document.querySelector('[role="dialog"][aria-modal="true"]') !== null

// The keys that move between the channels of `list`, the list on screen. They come before what
// has the focus (the message box, an open menu); an open dialog keeps its keys. A menu or panel
// that hangs from what is on screen closes before the move.
export function useChannelKeys(list: Channels | null) {
  const account = useAccount()
  useEffect(() => {
    if (!list) return
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.repeat) return
      const move = channelMove(e)
      if (!move || inDialog()) return
      e.preventDefault()
      e.stopPropagation()
      const to = channelAfter(list.state.get(), list.ends.get().of, move)
      if (to === null) return
      closePanels()
      account.store.getState().closeContextMenu()
      list.open(to)
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [list, account])
}

// Mod+/ opens the list of keyboard shortcuts in the settings.
export function useShortcutsKey() {
  const account = useAccount()
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.repeat || !shortcutsKey(e) || inDialog()) return
      e.preventDefault()
      closePanels()
      account.store.getState().openDialog({ kind: 'settings', section: 'information' })
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [account])
}
