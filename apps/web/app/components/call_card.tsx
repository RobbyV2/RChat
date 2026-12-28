'use client'
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { BellOff, GripHorizontal, Phone, PhoneOff } from 'lucide-react'
import {
  callCardPlace,
  callKeyAction,
  nudged,
  placeInside,
  useCallCard,
  type Box,
  type CardPlace,
} from '../lib/call_card'
import { time } from '../lib/platform/time'
import { useAccount } from '../lib/client/react'
import { useP2pApp } from '../lib/client/p2p_react'
import { ringWhileShown } from '../lib/call_sounds'
import { useMedia } from '../lib/use_media'
import { typesText } from '../lib/voice_keys'
import { CallButton, IconButton } from './controls'

// The cards of incoming calls: a stack under the top of the app that its owner can drag
// somewhere else in the window. On a narrow screen the cards are lines across the top.

const NARROW = '(width < 40rem)'

const windowBox = (): Box => ({ width: window.innerWidth, height: window.innerHeight })
// How far the app's own top (a title bar, a status bar) reaches down.
const topInset = () => parseFloat(getComputedStyle(document.body).paddingTop) || 0

// Where the stack's cards are and the room they take, as the place that keeps them there.
const cardsOf = (stack: Element): { at: CardPlace; size: Box } | null => {
  const rects = [...stack.children].map(c => c.getBoundingClientRect()).filter(r => r.width)
  if (!rects.length) return null
  const [left, top] = [Math.min(...rects.map(r => r.left)), Math.min(...rects.map(r => r.top))]
  const right = Math.max(...rects.map(r => r.right))
  const bottom = Math.max(...rects.map(r => r.bottom))
  return { at: { x: left, y: top }, size: { width: right - left, height: bottom - top } }
}

// The stack of call cards and lines, where it was put.
export function CallStack({ children }: { children: ReactNode }) {
  const place = useCallCard(s => s.place)
  const move = useCallCard(s => s.move)
  const narrow = useMedia(NARROW)
  const stack = useRef<HTMLDivElement>(null)
  useEffect(() => void callCardPlace(), [])
  const placed = !narrow && place !== null ? place : null
  // A window that shrank, or cards that grew, never leave the stack outside the window.
  useLayoutEffect(() => {
    const el = stack.current
    if (!el || !placed) return
    const fit = () => {
      const cards = cardsOf(el)
      if (!cards) return
      const inside = placeInside(placed, cards.size, windowBox(), topInset())
      if (inside.x !== placed.x || inside.y !== placed.y) move(inside)
    }
    fit()
    window.addEventListener('resize', fit)
    const sized = new ResizeObserver(fit)
    sized.observe(el)
    return () => {
      window.removeEventListener('resize', fit)
      sized.disconnect()
    }
  }, [placed, move])
  return (
    <div
      ref={stack}
      data-call-banner
      data-call-placed={placed ? true : undefined}
      style={placed ? { left: placed.x, top: placed.y } : undefined}
      className={`call-stack pointer-events-none fixed z-top flex flex-col overflow-y-auto empty:hidden ${
        placed ? 'call-stack-placed' : 'inset-x-0 top-app items-center'
      }`}
    >
      {children}
    </div>
  )
}

// The handle the stack is moved by: dragged with a pointer, or moved with the arrow keys (Shift
// for longer steps). Home puts the stack back under the top of the app.
function CallCardHandle() {
  const move = useCallCard(s => s.move)
  const keep = useCallCard(s => s.keep)
  const reset = useCallCard(s => s.reset)
  const narrow = useMedia(NARROW)
  const grab = useRef<{ dx: number; dy: number; size: Box } | null>(null)
  if (narrow) return null
  const now = (el: Element) => {
    const stack = el.closest('[data-call-banner]')
    return stack && cardsOf(stack)
  }
  const put = (to: CardPlace, size: Box) => move(placeInside(to, size, windowBox(), topInset()))
  return (
    <span className="call-card-handle">
      <IconButton
        icon={GripHorizontal}
        grip
        size="xs"
        label="Move the call card"
        tooltip="Drag to move"
        data-call-handle
        onPointerDown={e => {
          const from = now(e.currentTarget)
          if (e.button !== 0 || !from) return
          grab.current = { dx: e.clientX - from.at.x, dy: e.clientY - from.at.y, size: from.size }
          e.currentTarget.setPointerCapture(e.pointerId)
        }}
        onPointerMove={e => {
          const from = grab.current
          if (from) put({ x: e.clientX - from.dx, y: e.clientY - from.dy }, from.size)
        }}
        onPointerUp={() => {
          if (!grab.current) return
          grab.current = null
          keep()
        }}
        onPointerCancel={() => {
          grab.current = null
        }}
        onKeyDown={e => {
          if (e.key === 'Home') return reset()
          const from = now(e.currentTarget)
          const to = from && nudged(from.at, e.key, e.shiftKey)
          if (!from || !to) return
          e.preventDefault()
          put(to, from.size)
          keep()
        }}
      />
    </span>
  )
}

// The card of one incoming call: Accept, Decline, and Ignore, which hides it on this device
// while the call rings on. Once it has shown a moment, Ctrl+Enter accepts and Ctrl+Shift+Backspace
// declines (Cmd on Apple devices), except while typing in a text field; with several cards, the
// first one takes the keys.
export function IncomingCard({
  p2p = false,
  accepting = false,
  onAccept,
  onDecline,
  children,
}: {
  p2p?: boolean
  accepting?: boolean
  onAccept: () => void
  onDecline: () => void
  children: ReactNode
}) {
  const account = useAccount()
  const identity = useP2pApp()
  const peer = p2p ? identity : null
  const [ignored, setIgnored] = useState(false)
  const [answered, setAnswered] = useState(false)
  useEffect(() => {
    if (!ignored && !answered && !accepting && (!p2p || peer)) return ringWhileShown(account, peer)
  }, [account, peer, p2p, ignored, answered, accepting])
  const answer = (act: () => void) => {
    setAnswered(true)
    act()
  }
  const card = useRef<HTMLDivElement>(null)
  const keys = useRef({ onAccept, onDecline, accepting })
  useLayoutEffect(() => {
    keys.current = { onAccept, onDecline, accepting }
  })
  useEffect(() => {
    if (ignored) return
    const shown = time().now()
    const press = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return
      const inCard = e.target instanceof Node && card.current?.contains(e.target) === true
      const action = callKeyAction(e, typesText(e.target) && !inCard, time().now() - shown)
      const { onAccept, onDecline, accepting } = keys.current
      const act = action === 'accept' ? (accepting ? null : onAccept) : action && onDecline
      if (!act) return
      e.preventDefault()
      answer(act)
    }
    window.addEventListener('keydown', press)
    return () => window.removeEventListener('keydown', press)
  }, [ignored])
  if (ignored) return null
  return (
    <div
      ref={card}
      role="alertdialog"
      aria-label="Incoming call"
      data-p2p-call-card={p2p ? true : undefined}
      className="call-card max-w-screen-inset bg-surface-container-high shadow-elevation-3"
    >
      <CallCardHandle />
      {children}
      <div className="call-card-actions">
        <CallButton
          icon={BellOff}
          label="Ignore"
          tooltip="Ignore on this device"
          onClick={() => setIgnored(true)}
        />
        <CallButton
          icon={PhoneOff}
          tone="danger"
          label="Decline"
          onClick={() => answer(onDecline)}
        />
        <CallButton
          icon={Phone}
          tone="accept"
          label="Accept"
          disabled={accepting}
          onClick={() => answer(onAccept)}
        />
      </div>
    </div>
  )
}
