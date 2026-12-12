import { originAt } from './motion/origin'
import { fold } from './search_text'

export interface MenuTyping {
  prefix: string
  at: number
}

// Repeated initial letters cycle through matches. Continuing a word includes the
// current row first. This never activates a row, even when only one match remains.
export function menuMatch(
  items: readonly { label: string }[],
  current: number,
  key: string,
  now: number,
  typing: MenuTyping | null
): { index: number; typing: MenuTyping } | null {
  if (Array.from(key).length !== 1 || !key.trim()) return null
  const letter = fold(key)
  if (!letter) return null
  const prior = typing && now >= typing.at && now - typing.at < 650 ? typing.prefix : ''
  const next = prior === letter ? letter : prior + letter
  const lookup = (prefix: string) => {
    const start = current >= 0 && prefix !== letter ? current : current + 1
    for (let offset = 0; offset < items.length; offset++) {
      const index = (start + offset) % items.length
      if (fold(items[index].label.trimStart()).startsWith(prefix)) return index
    }
    return -1
  }
  const index = next.length <= 48 ? lookup(next) : -1
  if (index >= 0) return { index, typing: { prefix: next, at: now } }
  return { index: next === letter ? -1 : lookup(letter), typing: { prefix: letter, at: now } }
}

type Box = { left: number; top: number; width: number; height: number }
export type MenuPlace = { x: number; y: number } | { beside: Box }

// The app can start below a desktop title bar or end above the on-screen keyboard.
// Inputs are client coordinates, output is relative to the available app area.
export function placeMenu(
  place: MenuPlace,
  size: Pick<Box, 'width' | 'height'>,
  area: Box,
  rtl = false
) {
  const { width, height } = size
  const gutter = 8
  const minX = area.left + gutter
  const minY = area.top + gutter
  const maxX = area.left + area.width - width - gutter
  const maxY = area.top + area.height - height - gutter
  let x: number
  let y: number
  let origin: { x: number; y: number }
  if ('beside' in place) {
    const row = place.beside
    const right = row.left + row.width
    const spaceRight = area.left + area.width - gutter - right
    const spaceLeft = row.left - minX
    const useRight = spaceLeft >= width && spaceRight >= width
      ? !rtl
      : spaceRight > spaceLeft || (spaceRight === spaceLeft && !rtl)
    x = useRight ? right : row.left - width
    y = row.top - 6
    origin = { x: useRight ? right : row.left, y: row.top + row.height / 2 }
  } else {
    x = rtl ? place.x - width : place.x
    y = place.y
    origin = place
  }
  const left = Math.max(minX, Math.min(x, maxX))
  const top = Math.max(minY, Math.min(y, maxY))
  return {
    left: left - area.left,
    top: top - area.top,
    transformOrigin: originAt(origin, { left, top, width, height }),
  }
}
