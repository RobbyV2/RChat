// The size a resize handle gives its pane, in CSS pixels. `sign` is which way of the handle's
// axis grows the pane: 1 when moving right (or down) grows it, -1 when moving left (or up) does.

export interface Bounds {
  min: number
  max: number
  initial: number
}

export type Sign = 1 | -1

// Arrow keys move by one step, with Shift by a big one.
export const KEY_STEP = 16
export const BIG_STEP = 64

export const clampSize = (b: Bounds, n: unknown): number =>
  typeof n === 'number' && Number.isFinite(n)
    ? Math.round(Math.min(b.max, Math.max(b.min, n)))
    : b.initial

// The size after the pointer moved `delta` from where a drag started at `start`.
export const dragSize = (b: Bounds, start: number, delta: number, sign: Sign) =>
  clampSize(b, start + sign * delta)

// The size after a key on a handle along `axis`; null for a key the handle leaves alone. Home
// and End go to the smallest and largest size.
export const keySize = (
  b: Bounds,
  size: number,
  e: Pick<KeyboardEvent, 'key' | 'shiftKey'>,
  axis: 'x' | 'y',
  sign: Sign
): number | null => {
  if (e.key === 'Home') return b.min
  if (e.key === 'End') return b.max
  const [back, forth] = axis === 'x' ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown']
  const step = e.shiftKey ? BIG_STEP : KEY_STEP
  if (e.key === forth) return clampSize(b, size + sign * step)
  if (e.key === back) return clampSize(b, size - sign * step)
  return null
}
