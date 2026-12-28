import { MOVE_SLOP } from './long_press'

export type DrawerSide = 'left' | 'right'

interface Point {
  x: number
  y: number
  time: number
}

export interface DrawerDrag {
  open: DrawerSide | null
  origin: Point
  last: Point
  side: DrawerSide | null
  distance: number
  speed: number
}

// The phone reserves these strips for an inward Back gesture from either edge.
export const backEdgeWidth = (ios: boolean) => (ios ? 20 : 32)

export const startsInDrawerArea = (
  x: number,
  width: number,
  ios: boolean,
  leftInset: number,
  rightInset: number
) => {
  const edge = backEdgeWidth(ios)
  return x > Math.max(edge, leftInset) && width - x > Math.max(edge, rightInset)
}

export const startDrawerDrag = (origin: Point, open: DrawerSide | null): DrawerDrag => ({
  open,
  origin,
  last: origin,
  side: null,
  distance: 0,
  speed: 0,
})

// A null result gives the entire gesture back to the page. Once claimed, the same drawer follows
// the finger even when it changes direction.
export function drawerDrag(
  drag: DrawerDrag,
  point: Point,
  available: Readonly<Record<DrawerSide, boolean>>
): DrawerDrag | null {
  const dx = point.x - drag.origin.x
  const dy = point.y - drag.origin.y
  if (!drag.side) {
    if (Math.max(Math.abs(dx), Math.abs(dy)) <= MOVE_SLOP) return drag
    if (Math.abs(dx) <= 2 * Math.abs(dy)) return null
  }
  const side = drag.side ?? drag.open ?? (dx > 0 ? 'left' : 'right')
  const sign = (side === 'left' ? 1 : -1) * (drag.open ? -1 : 1)
  if (!available[side] || (!drag.side && dx * sign <= 0)) return null
  const dt = point.time - drag.last.time
  const speed = dt > 0 ? ((point.x - drag.last.x) * sign) / dt : drag.speed
  return { ...drag, side, last: point, distance: Math.max(0, dx * sign), speed }
}

export function releaseDrawer(drag: DrawerDrag, width: number, ios: boolean, now: number) {
  if (!drag.side || width <= 0) return drag.open
  const fling = now - drag.last.time <= 100 && Math.abs(drag.speed) >= 0.6
  const change = fling ? drag.speed > 0 : drag.distance >= width * (ios ? 0.5 : 0.4)
  if (!change) return drag.open
  return drag.open ? null : drag.side
}
