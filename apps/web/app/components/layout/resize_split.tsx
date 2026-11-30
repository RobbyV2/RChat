'use client'

import { useRef, useState } from 'react'
import { resizeHandleLook } from '../../lib/controls'
import type { Said } from '../../lib/label'
import { clampSize, dragSize, keySize, type Bounds } from '../../lib/resize'

// The handle that resizes a pane from one of its edges. It sits in the pane's positioned box, at
// its `edge` along `axis` (`x`: the end edge is the right one; `y`: the bottom one). Dragging,
// the arrow keys (Shift for bigger steps), Home and End size the pane within `bounds`, and a
// double-click puts it back at its initial size. `onSize` hears every size: `final` false while
// a drag goes on, true when it ends and after a key.
export function ResizeSplit<const L extends string = never>({
  label,
  axis = 'x',
  edge = 'end',
  size,
  bounds,
  onSize,
}: {
  label: Said<L>
  axis?: 'x' | 'y'
  edge?: 'start' | 'end'
  size: number
  bounds: Bounds
  onSize: (size: number, final: boolean) => void
}) {
  const sign = edge === 'end' ? 1 : -1
  const drag = useRef<{ from: number; start: number; last: number } | null>(null)
  const [dragging, setDragging] = useState(false)
  const at = (e: { clientX: number; clientY: number }) => (axis === 'x' ? e.clientX : e.clientY)
  const end = () => {
    const d = drag.current
    if (!d) return
    drag.current = null
    setDragging(false)
    onSize(d.last, true)
  }
  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label={label}
      title={label}
      aria-orientation={axis === 'x' ? 'vertical' : 'horizontal'}
      aria-valuenow={clampSize(bounds, size)}
      aria-valuemin={bounds.min}
      aria-valuemax={bounds.max}
      data-dragging={dragging ? '' : undefined}
      data-resize={axis}
      className={resizeHandleLook(axis, edge)}
      onPointerDown={e => {
        if (e.button !== 0) return
        e.preventDefault()
        e.currentTarget.setPointerCapture?.(e.pointerId)
        drag.current = { from: at(e), start: clampSize(bounds, size), last: size }
        setDragging(true)
      }}
      onPointerMove={e => {
        const d = drag.current
        if (!d) return
        d.last = dragSize(bounds, d.start, at(e) - d.from, sign)
        onSize(d.last, false)
      }}
      onPointerUp={end}
      onPointerCancel={end}
      onLostPointerCapture={end}
      onDoubleClick={() => onSize(bounds.initial, true)}
      onKeyDown={e => {
        const next = keySize(bounds, clampSize(bounds, size), e, axis, sign)
        if (next === null) return
        e.preventDefault()
        onSize(next, true)
      }}
    />
  )
}
