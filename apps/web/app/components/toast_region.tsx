'use client'

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from 'react'
import { restoreLayerFocus } from '../lib/layer_focus'
import { visibleControl } from '../lib/focusable'
import { FUNCTIONAL } from '../lib/motion/functional'
import { plays } from '../lib/motion/play'
import { Stack } from './layout'

type Reader = {
  paused: boolean
  reconcile: () => void
  previous: RefObject<Element | null>
}

const Region = createContext<Reader | null>(null)

export function useToastReader() {
  const reader = useContext(Region)
  if (!reader) throw new Error('A toast needs its region')
  return reader
}

// Hover and keyboard focus keep a stack still while it is being read. A tap should
// never pause every subsequent notification through a synthetic mouse event.
export function ToastRegion({
  kind,
  children,
}: {
  kind: 'actions' | 'notifications'
  children: ReactNode
}) {
  const actions = kind === 'actions'
  const region = useRef<HTMLElement>(null)
  const previous = useRef<Element | null>(null)
  const [hover, setHover] = useState(false)
  const [focus, setFocus] = useState(false)
  const [hidden, setHidden] = useState(false)
  const reconcile = useCallback(() => {
    const stack = region.current
    if (!stack?.childElementCount) {
      setHover(false)
      setFocus(false)
      previous.current = null
      return
    }
    if (!stack.matches(':hover')) setHover(false)
    if (!stack.contains(stack.ownerDocument.activeElement)) setFocus(false)
  }, [])
  useEffect(reconcile, [children, reconcile])
  useEffect(() => {
    // Server notifications retain their account's expiry policy in a background tab.
    if (!actions) return
    const change = () => setHidden(document.hidden)
    change()
    document.addEventListener('visibilitychange', change)
    return () => document.removeEventListener('visibilitychange', change)
  }, [actions])
  return (
    <Stack
      ref={region}
      as="section"
      aria-label={actions ? 'Action results' : 'Notifications'}
      aria-live={actions ? undefined : 'polite'}
      aria-relevant={actions ? undefined : 'additions text'}
      onPointerEnter={event => {
        if (event.pointerType !== 'touch') setHover(true)
      }}
      onPointerLeave={() => setHover(false)}
      onPointerCancel={() => setHover(false)}
      onFocus={event => {
        const from = event.relatedTarget
        if (!(from instanceof Element)) previous.current = null
        else if (!event.currentTarget.contains(from)) previous.current = from
        setFocus(event.target.matches(':focus-visible'))
      }}
      onBlur={event => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setFocus(false)
      }}
      gap={actions ? 'xs' : 'sm'}
      align={actions ? 'center' : 'stretch'}
      look={
        actions
          ? 'action-toasts'
          : 'notification-toasts pointer-events-auto empty:pointer-events-none sm:w-80 sm:self-end'
      }
      place={actions ? undefined : 'w-full'}
    >
      <Region value={{ paused: hover || focus || hidden, reconcile, previous }}>{children}</Region>
    </Stack>
  )
}

// Move keyboard focus before removing its control. Pointer dismissal leaves the
// user's next Tab stop alone and never raises the on-screen keyboard.
export function useToastCard(dismiss: () => void) {
  const { previous } = useToastReader()
  const card = useRef<HTMLDivElement>(null)
  const close = () => {
    const el = card.current
    const focus = el?.ownerDocument.activeElement
    if (el && focus instanceof HTMLElement && el.contains(focus)) {
      const keyboard = focus.matches(':focus-visible')
      const next = keyboard && (el.nextElementSibling ?? el.previousElementSibling)
      const target = next && next.querySelector('button:enabled')
      if (target && visibleControl(target)) {
        target.focus({ preventScroll: true })
        target.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
      } else {
        focus.blur()
        if (keyboard) restoreLayerFocus(previous.current, true)
      }
    }
    dismiss()
  }
  return {
    card,
    close,
    frame: {
      ref: plays('toast', card),
      'data-no-copy': '',
      onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
        if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.defaultPrevented)
          return
        event.preventDefault()
        event.stopPropagation()
        close()
      },
    },
  }
}

// Timed notifications count down. A task uses the same bottom edge but gets
// its value from the operation, independent of hover, time and motion settings.
export function ToastBar(
  props:
    { remaining: number; duration: number; paused: boolean } | { percent: number; label: string }
) {
  const progress = 'percent' in props
  return (
    <div
      aria-hidden={progress ? undefined : true}
      role={progress ? 'progressbar' : undefined}
      aria-label={progress ? props.label : undefined}
      aria-valuenow={progress ? props.percent : undefined}
      className="pointer-events-none absolute inset-x-2 bottom-0 h-0.5 overflow-hidden rounded-full bg-on-surface/10"
    >
      <div
        style={
          progress
            ? { transform: `scaleX(${props.percent / 100})` }
            : {
                animationDuration: `${props.remaining}ms`,
                animationPlayState: props.paused ? 'paused' : 'running',
                ['--notice-from' as string]: props.remaining / props.duration,
              }
        }
        className={`h-full origin-left bg-primary ${progress ? '' : FUNCTIONAL.countdown}`}
      />
    </div>
  )
}
