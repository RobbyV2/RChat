import { describe, expect, test } from 'bun:test'
import { placeAnchored, visibleArea } from '../floating'

const app = { left: 0, top: 36, width: 1000, height: 584 }
const zoom = { offsetLeft: 120, offsetTop: 10, width: 420, height: 410 }
const area = visibleArea(app, zoom)
const size = { width: 160, height: 100 }
const rect = { left: 260, right: 300, top: 90, bottom: 114 }

describe('floating panels', () => {
  test('uses the intersection of the app, title bar and panned view', () => {
    expect(visibleArea(app, null)).toEqual(app)
    expect(area).toEqual({ left: 120, top: 36, width: 420, height: 384 })
    expect(visibleArea(app, { ...zoom, offsetLeft: 800, offsetTop: 390 })).toEqual({
      top: 390,
      left: 800,
      width: 200,
      height: 230,
    })
    expect(visibleArea(app, { ...zoom, offsetTop: 800 }).height).toBe(0)
  })

  test('keeps the logical leading edge and local motion origin when zoomed', () => {
    expect(placeAnchored({ rect }, size, area)).toEqual({
      left: 260,
      top: 122,
      transformOrigin: '20px 0px',
    })
    expect(placeAnchored({ rect }, size, area, true)).toEqual({
      left: 140,
      top: 122,
      transformOrigin: '140px 0px',
    })
    expect(placeAnchored({ rect, align: 'end' }, size, area, true).left).toBe(260)
    expect(placeAnchored({ rect, align: 'center' }, size, area, true).left).toBe(200)
  })

  test('flips above a trigger near the keyboard', () => {
    expect(placeAnchored({ rect: { ...rect, top: 395, bottom: 415 } }, size, area)).toEqual({
      left: 260,
      top: 287,
      transformOrigin: '20px 100px',
    })
  })

  test('a profile stays reachable at each corner after zoom and a keyboard resize', () => {
    for (const width of [320, 360, 768, 1280]) {
      for (const scale of [1, 2]) {
        for (const height of [220, 480, 810]) {
          const view = { offsetLeft: 24, offsetTop: 64, width: width / scale, height }
          const bounds = visibleArea({ ...app, width: width + 32, height: 940 }, view)
          // The same eight-pixel edge used by .app-anchored after measuring
          // the visual viewport, including a pan to the right at 200%.
          const card = {
            width: Math.min(352, bounds.width - 16),
            height: Math.min(650, bounds.height - 16),
          }
          for (const x of [0, width]) {
            for (const y of [0, 920]) {
              const position = placeAnchored({ point: { x, y } }, card, bounds)
              expect(position.left >= bounds.left + 8).toBe(true)
              expect(position.top >= bounds.top + 8).toBe(true)
              expect(position.left + card.width <= bounds.left + bounds.width - 8).toBe(true)
              expect(position.top + card.height <= bounds.top + bounds.height - 8).toBe(true)
            }
          }
        }
      }
    }
  })

  test('clamps an offscreen press and centers an unmounted trigger in the visible area', () => {
    expect(placeAnchored({ point: { x: 0, y: 0 } }, size, area)).toEqual({
      left: 128,
      top: 44,
      transformOrigin: '0px 0px',
    })
    expect(placeAnchored({ point: { x: 900, y: 620 } }, size, area)).toEqual({
      left: 372,
      top: 312,
      transformOrigin: '160px 100px',
    })
    expect(placeAnchored({ rect: null }, size, area)).toEqual({
      left: 250,
      top: 178,
      transformOrigin: '80px 50px',
    })
  })
})
