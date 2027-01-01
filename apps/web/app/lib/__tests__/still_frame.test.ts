import { expect, test } from 'bun:test'
import { watchStillFrame } from '../still_frame'
import { own } from './helpers/fixture'

function preview(ready = true) {
  const image = { complete: true, naturalWidth: 4096, naturalHeight: 4096 }
  const ref = { current: ready ? image : null }
  const draws: number[][] = []
  let load: ((e: object) => void) | undefined
  let observed: object | null = null
  let resize!: (entries: object[]) => void
  const view = {
    devicePixelRatio: 1,
    ResizeObserver: class {
      constructor(callback: typeof resize) {
        resize = callback
      }
      observe(target: object) {
        observed = target
      }
      disconnect() {
        observed = null
      }
    },
  }
  const canvas = {
    width: 0,
    height: 0,
    ownerDocument: { defaultView: view },
    parentElement: {
      addEventListener: (_: string, listener: typeof load) => (load = listener),
      removeEventListener: () => (load = undefined),
    },
    getContext: () => ({
      drawImage: (_: object, ...bounds: number[]) => draws.push(bounds),
    }),
  }
  const stop = own(
    watchStillFrame(
      ref as { current: HTMLImageElement | null },
      canvas as unknown as HTMLCanvasElement
    ),
    stop => stop()
  )
  const size = (width: number, height: number) => {
    if (observed === canvas) resize([{ contentRect: { width, height } }])
    return canvas.width * canvas.height
  }
  return { view, image, ref, draws, size, stop, load: (target: object) => load?.({ target }) }
}

test('a 128px thumbnail reserves one 1024th of a 4096px square at 1x and one 256th at 2x', () => {
  const { view, image, draws, size } = preview()
  const native = image.naturalWidth * image.naturalHeight
  expect(draws).toEqual([])
  expect(size(128, 128)).toBe(native / 1024)
  view.devicePixelRatio = 2
  expect(size(128, 128)).toBe(native / 256)
  size(128, 128)
  expect(draws).toEqual([
    [0, 0, 128, 128],
    [0, 0, 256, 256],
  ])
  expect(size(0, 128)).toBe(0)
  expect(size(128, 128)).toBe(256 ** 2)
  expect(draws).toHaveLength(3)
})

test('object-cover keeps the source aspect and zooming retains at most native pixels', () => {
  const { view, image, draws, size } = preview()
  image.naturalHeight = 2048
  view.devicePixelRatio = 1.5
  size(100, 100)
  size(4096, 2048)
  size(8192, 4096)
  expect(draws).toEqual([
    [0, 0, 300, 150],
    [0, 0, 4096, 2048],
  ])
})

test('a late or replaced image at the same size paints once after layout', () => {
  const { image, ref, draws, size, load, stop } = preview(false)
  ref.current = image
  load({})
  expect(size(64, 64)).toBe(0)
  image.complete = false
  load(image)
  expect(size(64, 64)).toBe(0)
  image.complete = true
  load(image)
  expect(size(0, 0)).toBe(0)
  expect(draws).toEqual([])
  size(64, 64)
  ref.current = { ...image }
  load(ref.current)
  size(64, 64)
  stop()
  load(ref.current)
  expect(size(128, 128)).toBe(0)
  expect(draws).toEqual([
    [0, 0, 64, 64],
    [0, 0, 64, 64],
  ])
})
