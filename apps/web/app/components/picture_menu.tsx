'use client'

import { useLayoutEffect, useRef, type MouseEvent, type ReactNode } from 'react'
import { registerAppActions } from '../lib/actions'
import { ctxFor } from '../lib/actions/ctx'
import { openActionMenu } from '../lib/actions/menu'
import { runAction } from '../lib/actions/registry'
import { useAccount, useStore } from '../lib/client/react'
import { useP2pApp } from '../lib/client/p2p_react'
import type { PictureSubject } from '../lib/original_picture'
import { longPress } from './context_menu'
import { Hotspot, MediaButton, Pressable } from './controls'

// Profile media opens directly. Right-click, the menu key and long press still offer its
// actions. A server icon keeps the options menu as its primary action.
export function PictureMenu({
  subject,
  available = true,
  children,
}: {
  subject: PictureSubject
  available?: boolean
  children?: ReactNode
}) {
  const acct = useAccount()
  const app = useP2pApp()
  const visible = !useStore(s => s.streamer) && available
  const inRoom = (subject.kind === 'peer' || subject.kind === 'banner') && !!subject.room
  const peer = inRoom || subject.kind === 'peer' || subject.kind === 'room' ? app : null
  const server = subject.kind === 'server' || subject.kind === 'room'
  const user = subject.kind === 'user' || subject.kind === 'remote' ? subject.user : null
  const banner = subject.kind === 'banner' ? subject : null
  const image = subject.kind === 'remote' ? subject.blob : user?.avatar_image
  const active = useRef<AbortController | null>(null)
  // A P2P member's menu is itself the profile. Opening its picture dismisses the menu,
  // so the member/identity checks in originalPicture own that specific lifetime.
  useLayoutEffect(() => {
    active.current = null
    if (server || inRoom || !visible) return
    const lifetime = new AbortController()
    active.current = lifetime
    return () => lifetime.abort()
  }, [
    acct,
    server,
    inRoom,
    visible,
    user?.username,
    user?.avatar_kind,
    user?.avatar_color,
    image,
    banner?.seed,
    banner?.background,
  ])

  if (!server && !visible) return children ?? null
  const target = () => ({
    kind: 'picture' as const,
    subject,
    lifetime: active.current?.signal,
  })
  const open = (x: number, y: number) => {
    registerAppActions()
    openActionMenu(x, y, target(), undefined, acct, peer)
  }
  if (server)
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

  const view = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation()
    registerAppActions()
    if (inRoom) acct.store.getState().closeContextMenu()
    const ctx = ctxFor(acct.store.getState(), target(), 'button', acct, peer)
    void runAction('picture_view', { ...ctx, element: event.currentTarget })
  }
  const props = { ...longPress(open), onClick: view, 'aria-haspopup': 'dialog' as const }
  return banner ? (
    <Hotspot label="View profile banner" {...props} />
  ) : (
    <MediaButton shape="round" zoom label="View profile picture" place="flex shrink-0" {...props}>
      {children}
    </MediaButton>
  )
}
