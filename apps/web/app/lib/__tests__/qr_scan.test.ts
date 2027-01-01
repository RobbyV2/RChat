import { expect, test } from 'bun:test'
import { scanner, setScanner, type QrScanner } from '../platform'
import { scanCamera, scanPicture } from '../qr_scan'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

function camera(decode: QrScanner['decode']) {
  const clock = testClock()
  own(scanner(), setScanner)
  setScanner({ canUseCamera: () => true, decode })
  const codes: (string | null)[] = []
  const frames: number[][] = []
  let canvases = 0
  let resizes = 0
  const video = {
    videoWidth: 1920,
    videoHeight: 1080,
    readyState: 2,
    srcObject: null,
    play: async () => {},
    pause() {},
    ownerDocument: {
      createElement() {
        canvases++
        let width = 0
        let height = 0
        const canvas = {
          get width() {
            return width
          },
          set width(w: number) {
            resizes++
            width = w
          },
          get height() {
            return height
          },
          set height(h: number) {
            resizes++
            height = h
          },
          getContext: () => ({
            canvas,
            drawImage() {},
            getImageData() {
              frames.push([width, height])
              return { width, height }
            },
          }),
        }
        return canvas
      },
    },
  }
  const start = (permission: Promise<void> = Promise.resolve()) => {
    let stops = 0
    const track = Object.assign(new EventTarget(), { stop: () => stops++ })
    const media = { getTracks: () => [track] } as unknown as MediaStream
    const stop = own(
      scanCamera(video as unknown as HTMLVideoElement, code => codes.push(code), {
        async getUserMedia() {
          await permission
          return media
        },
      }),
      stop => stop()
    )
    return { stop, media, track, stops: () => stops }
  }
  return { clock, start, video, codes, frames, canvases: () => canvases, resizes: () => resizes }
}

test('stopping a camera drops its pending decode without interrupting another scan', async () => {
  const first = Promise.withResolvers<string | null>()
  const second = Promise.withResolvers<string | null>()
  const scans = [first, second]
  const c = camera(() => scans.shift()!.promise)
  const old = c.start()
  await c.clock.pass(1000)
  expect(c.frames).toHaveLength(1)
  old.stop()
  expect(c.video.srcObject).toBeNull()
  expect(c.clock.pending).toBe(0)
  const current = c.start()
  await c.clock.pass(250)
  expect(c.frames).toHaveLength(2)
  first.resolve('old')
  await c.clock.flush()
  expect(c.codes).toEqual([])
  expect(c.video.srcObject).toBe(current.media)
  expect(current.stops()).toBe(0)
  second.resolve('current')
  await c.clock.pass(500)
  expect(c.codes).toEqual(['current'])
  expect(c.video.srcObject).toBeNull()
  expect(c.clock.pending).toBe(0)
  current.stop()
  expect([old.stops(), current.stops()]).toEqual([1, 1])
})

test('a late camera permission releases its tracks without replacing the active stream', async () => {
  const c = camera(async () => null)
  const pending = Promise.withResolvers<void>()
  const old = c.start(pending.promise)
  old.stop()
  const current = c.start()
  await c.clock.flush()
  pending.resolve()
  await c.clock.flush()
  expect(old.stops()).toBe(1)
  expect(c.video.srcObject).toBe(current.media)
  expect(c.canvases()).toBe(1)
  expect(c.clock.pending).toBe(1)
  current.stop()
  expect(current.stops()).toBe(1)
})

test('the same canvas serves every camera frame, resizing only on a change of dimensions', async () => {
  const c = camera(async () => null)
  c.video.readyState = 1
  const current = c.start()
  await c.clock.pass(500)
  expect(c.frames).toEqual([])
  c.video.readyState = 2
  await c.clock.pass(500)
  expect(c.frames).toEqual([
    [1024, 576],
    [1024, 576],
  ])
  expect(c.resizes()).toBe(2)
  c.video.videoWidth = 480
  c.video.videoHeight = 640
  await c.clock.pass(500)
  expect(c.frames.slice(2)).toEqual([
    [480, 640],
    [480, 640],
  ])
  expect(c.resizes()).toBe(4)
  expect(c.canvases()).toBe(1)
  current.stop()
  expect(c.clock.pending).toBe(0)
})

test('when the camera ends the last frame cannot submit a code', async () => {
  const pending = Promise.withResolvers<string | null>()
  const c = camera(() => pending.promise)
  const current = c.start()
  await c.clock.pass(250)
  expect(c.frames).toHaveLength(1)
  current.track.dispatchEvent(new Event('ended'))
  pending.resolve('last frame')
  await c.clock.flush()
  expect(c.codes).toEqual([null])
  expect(c.video.srcObject).toBeNull()
  expect(c.clock.pending).toBe(0)
  expect(current.stops()).toBe(1)
})

test('camera decode failure stops capture and reports a single failure', async () => {
  const c = camera(async () => {
    throw new Error('decoder unavailable')
  })
  const current = c.start()
  await c.clock.pass(1000)
  expect(c.codes).toEqual([null])
  expect(current.stops()).toBe(1)
  expect(c.clock.pending).toBe(0)
})

test('a cancelled picture releases its bitmap as soon as it loads', async () => {
  const old = Object.getOwnPropertyDescriptor(globalThis, 'createImageBitmap')
  own(old, descriptor => {
    if (descriptor) Object.defineProperty(globalThis, 'createImageBitmap', descriptor)
    else Reflect.deleteProperty(globalThis, 'createImageBitmap')
  })
  let closed = 0
  Object.defineProperty(globalThis, 'createImageBitmap', {
    configurable: true,
    value: async () => ({
      close() {
        closed++
      },
    }),
  })
  const controller = new AbortController()
  const loading = scanPicture(new File([], 'test.png'), controller.signal)
  controller.abort()
  expect(await loading).toBeNull()
  expect(closed).toBe(1)
})
