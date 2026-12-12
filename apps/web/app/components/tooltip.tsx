'use client'

import {
  cloneElement,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type HTMLAttributes,
  type ReactElement,
  type ReactNode,
} from 'react'
import { createPortal } from 'react-dom'
import { Covered } from './covered'
import { listenForTooltips, placeTooltip, type TipSide } from '../lib/tooltip'
import { tooltipText } from '../lib/controls'
import { plays } from '../lib/motion/play'

type Trigger = ReactElement<
  HTMLAttributes<HTMLElement> & Record<`data-${string}`, string | undefined>
>
type TipProps = {
  children: Trigger
  content: ReactNode
  heading?: ReactNode
  side?: TipSide
}
type Target = { anchor: HTMLElement; side: TipSide }
type Present = (target: Target | null) => void

// Rich content draws from the trigger's own account and identity, even in a portal.
const rich = new Map<string, Present>()

function Card({ anchor, side, content, heading }: Target & Pick<TipProps, 'content' | 'heading'>) {
  const id = useId()
  const ref = useRef<HTMLDivElement>(null)
  const named = anchor.hasAttribute('data-tip-name')
  const describes =
    !anchor.hasAttribute('data-tip-overflow') &&
    (!!heading || typeof content !== 'string' || content !== anchor.getAttribute('aria-label'))
  useLayoutEffect(() => {
    const card = ref.current
    if (!card || !card.isConnected || !anchor.isConnected) return
    const doc = anchor.ownerDocument
    const win = doc.defaultView!
    const viewport = win.visualViewport
    if (typeof card.showPopover === 'function' && !card.matches(':popover-open')) card.showPopover()
    const place = () => {
      const width = Math.min(viewport?.width ?? win.innerWidth, doc.documentElement.clientWidth)
      const height = viewport?.height ?? win.innerHeight
      card.style.setProperty('--app-tooltip-width', width + 'px')
      card.style.setProperty('--app-tooltip-height', height + 'px')
      const pos = placeTooltip(
        anchor.getBoundingClientRect(),
        { width: card.offsetWidth, height: card.offsetHeight },
        { width, height, left: viewport?.offsetLeft, top: viewport?.offsetTop },
        side
      )
      card.style.left = pos.left + 'px'
      card.style.top = pos.top + 'px'
      card.dataset.side = pos.side
      card.style.setProperty('--app-tooltip-arrow', pos.arrow + 'px')
    }
    place()
    const resize = new ResizeObserver(place)
    resize.observe(card)
    resize.observe(anchor)
    win.addEventListener('resize', place)
    viewport?.addEventListener('resize', place)
    return () => {
      resize.disconnect()
      win.removeEventListener('resize', place)
      viewport?.removeEventListener('resize', place)
    }
  }, [anchor, side])
  useLayoutEffect(() => {
    if (!describes) return
    const focus = anchor.ownerDocument.activeElement
    const control =
      focus &&
      (anchor.contains(focus) ||
        (named &&
          focus.contains(anchor) &&
          focus.matches('button, a, [role="button"], [role="link"]')))
        ? focus
        : anchor
    const ids = () => (control.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean)
    control.setAttribute('aria-describedby', [...new Set([...ids(), id])].join(' '))
    return () => {
      const remaining = ids().filter(x => x !== id)
      if (remaining.length) control.setAttribute('aria-describedby', remaining.join(' '))
      else control.removeAttribute('aria-describedby')
    }
  }, [anchor, describes, id, named])
  const doc = anchor.ownerDocument
  return createPortal(
    <div
      ref={plays('tooltip', ref)}
      role="tooltip"
      id={id}
      popover="manual"
      data-tooltip-card=""
      data-no-copy=""
      className="app-tooltip"
    >
      <Covered as="div" what="title" on={named} look="app-tooltip-body" dir="auto">
        {heading && <strong>{heading}</strong>}
        {content}
      </Covered>
    </div>,
    anchor.closest('dialog[open]') ?? doc.fullscreenElement ?? doc.body
  )
}

export function TooltipHost() {
  const [plain, setPlain] = useState<(Target & { content: string }) | null>(null)
  useEffect(() => {
    let previous: Present | undefined
    return listenForTooltips(document, anchor => {
      previous?.(null)
      previous = undefined
      if (!anchor) {
        setPlain(null)
        return
      }
      const side = (anchor.dataset.tipSide ?? 'top') as TipSide
      const display = rich.get(anchor.dataset.tipId ?? '')
      if (display) {
        setPlain(null)
        previous = display
        display({ anchor, side })
      } else if (anchor.dataset.tooltip) {
        setPlain({ anchor, side, content: anchor.dataset.tooltip })
      } else setPlain(null)
    })
  }, [])
  return plain && <Card {...plain} />
}

function RichTip({
  children,
  content,
  heading,
  side,
  overflow,
}: TipProps & { overflow?: boolean }) {
  const id = useId()
  const [target, setTarget] = useState<Target | null>(null)
  useLayoutEffect(() => {
    rich.set(id, setTarget)
    return () => {
      rich.delete(id)
    }
  }, [id])
  return (
    <>
      {cloneElement(children, {
        ...tooltipText(''),
        'data-tip-id': id,
        'data-tip-side': side,
        'data-tip-overflow': overflow ? '' : undefined,
      })}
      {target && <Card {...target} content={content} heading={heading} />}
    </>
  )
}

export function Tooltip({
  children,
  content,
  heading,
  side,
  overflow,
}: TipProps & { overflow?: boolean }) {
  if (content === null || content === undefined || content === '') return children
  if (typeof content === 'string' && !heading) {
    return cloneElement(children, {
      ...tooltipText(content),
      'data-tip-side': side,
      'data-tip-overflow': overflow ? '' : undefined,
    })
  }
  return (
    <RichTip content={content} heading={heading} side={side} overflow={overflow}>
      {children}
    </RichTip>
  )
}

export function OverflowTip(props: TipProps) {
  return <Tooltip {...props} overflow />
}
