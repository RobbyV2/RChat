'use client'

import { useAccount } from '../lib/client/react'
import { channelAfter, serverAfter, type ChannelMove } from '../lib/nav_keys'
import type { Channels } from '../lib/place/channels'
import { RAIL_SLOTS, type AppAction } from '../lib/keybinds'
import { useKeyAction, useKeyActions } from './app_keys'
import { closePanels } from './ui'

// The keys that move between the channels of `list`, the list on screen. A menu or panel that
// hangs from what is on screen closes before the move.
export function useChannelKeys(list: Channels | null) {
  const account = useAccount()
  const move = (how: ChannelMove) =>
    list &&
    (() => {
      const to = channelAfter(list.state.get(), list.ends.get().of, how)
      if (to === null) return
      closePanels()
      account.store.getState().closeContextMenu()
      list.open(to)
    })
  useKeyAction('channelUp', move({ dir: -1, to: 'any' }))
  useKeyAction('channelDown', move({ dir: 1, to: 'any' }))
  useKeyAction('unreadUp', move({ dir: -1, to: 'unread' }))
  useKeyAction('unreadDown', move({ dir: 1, to: 'unread' }))
  useKeyAction('mentionUp', move({ dir: -1, to: 'mention' }))
  useKeyAction('mentionDown', move({ dir: 1, to: 'mention' }))
}

// The rail of the server on screen: its servers in the order it shows them, and how one opens.
export interface ServerRailKeys {
  current: string
  order: () => readonly string[]
  open: (server: string) => void
}

// The keys that move to the server above or below in the rail of `rail`, the server on screen,
// the same way as the channel keys.
export function useServerKeys(rail: ServerRailKeys | null) {
  const account = useAccount()
  const move = (dir: -1 | 1) =>
    rail &&
    (() => {
      const to = serverAfter(rail.order(), rail.current, dir)
      if (to === null) return
      closePanels()
      account.store.getState().closeContextMenu()
      rail.open(to)
    })
  useKeyAction('serverUp', move(-1))
  useKeyAction('serverDown', move(1))
}

// The key that opens the list of keyboard shortcuts in the settings.
export function useShortcutsKey() {
  const account = useAccount()
  useKeyAction('shortcuts', () => {
    closePanels()
    account.store.getState().openDialog({ kind: 'settings', section: 'information' })
  })
}

// A rail's numbered entries, each the servers it opens (a folder's, the first of them), and how
// a server opens.
export interface RailEntries {
  entries: () => readonly (readonly string[])[]
  open: (server: string) => void
}

// The keys that open the first to the eighth entry of the rail `rail` and, with `home`, home.
export function useRailKeys(rail: RailEntries | null, home?: () => void) {
  const account = useAccount()
  const go = (run: () => void) => () => {
    closePanels()
    account.store.getState().closeContextMenu()
    run()
  }
  const runs: Partial<Record<AppAction, () => void>> = {}
  if (home) runs.railHome = go(home)
  if (rail)
    RAIL_SLOTS.forEach((slot, i) => {
      runs[slot] = go(() => {
        const first = rail.entries()[i]?.[0]
        if (first !== undefined) rail.open(first)
      })
    })
  useKeyActions(runs)
}
