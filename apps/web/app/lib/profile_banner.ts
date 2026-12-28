import { validColor } from './hex_color'

// A contour drawing in the same 400 × 96 space as the profile header. Keep the
// left side quiet for the avatar and the crest visible in a narrow crop.
export const profileBannerSvg = (seed: string, background: string) => {
  let state = 2166136261
  for (let i = 0; i < seed.length; i++) state = Math.imul(state ^ seed.charCodeAt(i), 16777619)
  const pick = (low: number, high: number) => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0
    return low + Math.floor((state / 4294967296) * (1 + high - low))
  }
  const color = validColor(background) ? background.toLowerCase() : '#6750a4'
  const rgb = parseInt(color.slice(1), 16)
  const light = (rgb >> 16) * 3 + ((rgb >> 8) & 255) * 6 + (rgb & 255)
  const ink = light < 700 ? '#ffffff' : '#160e25'
  const crest = pick(257, 320)
  const height = pick(-6, 16)
  const slope = pick(-9, 10)
  const span = pick(68, 101)
  const spacing = pick(16, 23)
  const count = pick(3, 4)
  const cx = crest + (pick(0, 1) ? pick(30, 70) : -pick(50, 76))
  const cy = pick(5, 41)
  const radius = pick(20, 39)
  const paths = []
  for (let i = 0; i < count; i++) {
    const x = crest + i * slope
    const y = height + i * spacing
    const reach = span - i * 11
    const base = 103 + i * 12
    paths.push(
      `<path d="M${x - reach * 2.5} ${base} C${x - reach} ${base} ${x - reach} ${y} ${x} ${y} S${x + reach} ${base} 470 ${base}"/>`
    )
  }
  return (
    '<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="384" viewBox="0 0 400 96" preserveAspectRatio="xMaxYMid slice">' +
    `<rect width="400" height="96" fill="${color}"/>` +
    `<g fill="none" stroke="${ink}" stroke-opacity="${light < 700 ? 0.16 : 0.24}">` +
    paths.join('') +
    `<circle cx="${cx}" cy="${cy}" r="${radius}"/></g></svg>`
  )
}
