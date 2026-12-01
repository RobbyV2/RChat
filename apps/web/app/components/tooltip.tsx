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
  useLayoutEffect(() => {
    const card = ref.current!
    const doc = anchor.ownerDocument
    const win = doc.defaultView!
    card.showPopover?.()
    const place = () => {
      const pos = placeTooltip(
        anchor.getBoundingClientRect(),
        card.getBoundingClientRect(),
        { width: doc.documentElement.clientWidth, height: win.innerHeight },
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
    const ids = () => (anchor.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean)
    anchor.setAttribute('aria-describedby', [...new Set([...ids(), id])].join(' '))
    return () => {
      resize.disconnect()
      win.removeEventListener('resize', place)
      const remaining = ids().filter(x => x !== id)
      if (remaining.length) anchor.setAttribute('aria-describedby', remaining.join(' '))
      else anchor.removeAttribute('aria-describedby')
    }
  }, [anchor, side, id])
  const doc = anchor.ownerDocument
  return createPortal(
    <div
      ref={plays('tooltip', ref)}
      role="tooltip"
      id={id}
      popover="manual"
      data-tooltip-card=""
      className="app-tooltip"
    >
      {heading && <strong>{heading}</strong>}
      {content}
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
      } else {
        setPlain({ anchor, side, content: anchor.dataset.tooltip ?? '' })
      }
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
