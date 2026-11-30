'use client'

import { useSyncExternalStore, type ReactNode } from 'react'
import { openActionMenu } from '../lib/actions/menu'
import { useAccount } from '../lib/client/react'
import { useP2pApp } from '../lib/client/p2p_react'
import { originalPicture, type PictureSubject } from '../lib/original_picture'
import { longPress } from './context_menu'
import { Pressable } from './controls'

// A profile or server picture opens its own menu from the keyboard, pointer or a long press.
// The generated avatar keeps its usual appearance when there is no accessible uploaded file.
export function PictureMenu({
  subject,
  children,
}: {
  subject: PictureSubject
  children: ReactNode
}) {
  const acct = useAccount()
  const app = useP2pApp()
  const peer = subject.kind === 'peer' || subject.kind === 'room' ? app : null
  const shown = () => originalPicture(acct, peer, subject) !== null
  const has = useSyncExternalStore(
    listener => {
      const off = acct.store.subscribe(listener)
      const offPeer = peer?.useP2p.subscribe(listener)
      return () => {
        off()
        offPeer?.()
      }
    },
    shown,
    shown
  )
  if (!has) return <>{children}</>
  const open = (x: number, y: number) =>
    openActionMenu(x, y, { kind: 'picture', subject }, undefined, acct, peer)
  return (
    <Pressable
      shape="round"
      label="Picture options"
      aria-haspopup="menu"
      {...longPress(open)}
      onClick={e => {
        e.stopPropagation()
        const r = e.currentTarget.getBoundingClientRect()
        open(r.left, r.bottom)
      }}
    >
      {children}
    </Pressable>
  )
}
