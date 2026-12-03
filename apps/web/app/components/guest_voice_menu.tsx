'use client'
import { useAccount } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { guestIdOf } from '../lib/p2p/voice_guests'

import { openActionMenu, useHasMenu } from '../lib/actions/menu'
import type { Target } from '../lib/actions/types'
import { guestLabel, isGuestName } from '../lib/guest_voice'
import { useStore } from '../lib/store'

export const GUEST_MENU = 'guest-voice'

// Opens the staff menu of the guest `name` in the voice of `server` at a point, or null when you
// can't act on it (not a guest, or you lack the permissions). Accounts skip the registry.
export function useGuestMenu(server: string | null, name: string) {
  const acct = useAccount()

  const target: Target | null =
    server === null || !isGuestName(name) ? null : { kind: 'voice_guest', server, name }
  const has = useHasMenu(target)
  if (target === null || !has) return null
  return (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      target,
      {
        owner: `${GUEST_MENU}:${name}`,
        header: <span className="text-sm font-medium text-on-surface">{guestLabel(name)}</span>,
      },
      acct
    )
}

export const useGuestMenuOpen = (name: string) =>
  useStore(s => s.contextMenu?.owner === `${GUEST_MENU}:${name}`)

// Opens the moderators' menu of the guest `name` in the voice channel of a P2P server you are in
// at a point, or null when you can't act on it. `on`: the tile is someone else's in that channel.
export function useRoomGuestMenu(name: string, on: boolean) {
  const acct = useAccount()
  const app = useP2pApp()
  const v = useP2p(s => (on && s.voice ? s.servers[s.voice.room] : undefined))
  const target: Target | null =
    on && v && guestIdOf(name) !== null ? { kind: 'p2p_voice_guest', v, name } : null
  const has = useHasMenu(target)
  if (target === null || !has || !app) return null
  return (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      target,
      {
        owner: `${GUEST_MENU}:${name}`,
        header: <span className="text-sm font-medium text-on-surface">{guestLabel(name)}</span>,
      },
      acct,
      app
    )
}
