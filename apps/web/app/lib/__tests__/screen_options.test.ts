import { describe, expect, test } from 'bun:test'
import {
  DEFAULT_SHARE_CAPS,
  DEFAULT_SHARE_OPTIONS,
  offeredHeights,
  offeredRates,
  SHARE_OPTIONS,
  shareFrom,
  shareTarget,
  targetLabel,
  targetLine,
  type ShareOptions,
} from '../screen_options'

const custom = (height: ShareOptions['height'], fps: ShareOptions['fps']): ShareOptions => ({
  ...DEFAULT_SHARE_OPTIONS,
  preset: 'custom',
  height,
  fps,
  audio: true,
  preview: true,
})
const WIDE = { height: 2160, fps: 120, kbps: 50_000 }

describe('share targets', () => {
  test('sharp text is 1080p at 30 with the text hint and keeps its size', () => {
    expect(shareTarget(DEFAULT_SHARE_OPTIONS, DEFAULT_SHARE_CAPS)).toEqual({
      width: 1920,
      height: 1080,
      fps: 30,
      bitrate: 4_500_000,
      hint: 'text',
      degradation: 'maintain-resolution',
    })
  })

  test('smooth is 1440p at 60 with the motion hint and keeps its frame rate', () => {
    expect(shareTarget({ ...DEFAULT_SHARE_OPTIONS, preset: 'smooth' }, DEFAULT_SHARE_CAPS)).toEqual(
      {
        width: 2560,
        height: 1440,
        fps: 60,
        bitrate: 6_000_000,
        hint: 'motion',
        degradation: 'maintain-framerate',
      }
    )
  })

  test('a named preset ignores the custom numbers stored beside it', () => {
    const target = shareTarget(
      { ...DEFAULT_SHARE_OPTIONS, preset: 'text', height: 240, fps: 120, audio: false },
      WIDE
    )
    expect([target.height, target.fps]).toEqual([1080, 30])
  })

  test('the budget is the larger of the table and the per-pixel rate, under the cap', () => {
    expect(shareTarget(custom(240, 15), WIDE).bitrate).toBe(300_000)
    expect(shareTarget(custom(720, 60), WIDE).bitrate).toBe(4_500_000)
    expect(shareTarget(custom(2160, 120), WIDE).bitrate).toBe(Math.round(0.02 * 3840 * 2160 * 120))
    expect(shareTarget(custom(2160, 120), { ...WIDE, kbps: 12_000 }).bitrate).toBe(12_000_000)
    expect(shareTarget(custom(1080, 30), { ...WIDE, kbps: 300 }).bitrate).toBe(300_000)
  })

  test("an instance's caps hold every choice", () => {
    const target = shareTarget(custom(2160, 120), DEFAULT_SHARE_CAPS)
    expect([target.width, target.height, target.fps]).toEqual([2560, 1440, 60])
    const small = shareTarget(
      { ...DEFAULT_SHARE_OPTIONS, preset: 'smooth' },
      {
        height: 720,
        fps: 20,
        kbps: 1000,
      }
    )
    expect([small.height, small.fps, small.bitrate]).toEqual([720, 15, 1_000_000])
    const least = shareTarget(custom(1080, 60), { height: 1, fps: 1, kbps: 1 })
    expect([least.height, least.fps, least.bitrate]).toEqual([240, 15, 1000])
  })

  test('a custom share keeps its size, and so does a source-sized or starved smooth one', () => {
    expect(shareTarget(custom(1080, 60), WIDE).hint).toBe('detail')
    expect(shareTarget(custom(1080, 60), WIDE).degradation).toBe('maintain-resolution')
    const starved = shareTarget(
      { ...DEFAULT_SHARE_OPTIONS, preset: 'smooth' },
      {
        ...WIDE,
        kbps: 400,
      }
    )
    expect(starved.degradation).toBe('maintain-resolution')
  })

  test('the choices offered stop at the caps', () => {
    expect(offeredHeights(DEFAULT_SHARE_CAPS)).toEqual([240, 480, 720, 1080, 1440])
    expect(offeredRates(DEFAULT_SHARE_CAPS)).toEqual([15, 30, 60])
    expect(offeredHeights(WIDE)).toEqual([240, 480, 720, 1080, 1440, 2160])
    expect(offeredRates(WIDE)).toEqual([15, 30, 60, 90, 120])
    expect(offeredHeights({ ...WIDE, height: 100 })).toEqual([240])
  })

  test('labels', () => {
    expect(targetLabel(shareTarget(DEFAULT_SHARE_OPTIONS, WIDE))).toBe('1080p at 30 FPS')
    expect(targetLabel(shareTarget(custom(2160, 60), WIDE))).toBe(
      "Your screen's resolution at 60 FPS"
    )
  })

  test('a preset says what it keeps on a slow connection, a custom choice only its picture', () => {
    expect(targetLine(shareTarget(DEFAULT_SHARE_OPTIONS, DEFAULT_SHARE_CAPS))).toBe(
      '1080p at 30 FPS. Keeps the picture sharp on a slow connection.'
    )
    expect(
      targetLine(shareTarget({ ...DEFAULT_SHARE_OPTIONS, preset: 'smooth' }, DEFAULT_SHARE_CAPS))
    ).toBe('1440p at 60 FPS. Keeps motion smooth on a slow connection.')
    expect(targetLine(shareTarget(custom(480, 15), DEFAULT_SHARE_CAPS))).toBe('480p at 15 FPS')
  })
})

describe('the stored setting', () => {
  test('round trips', () => {
    const options: ShareOptions = {
      source: 'device',
      device: 'capture-card',
      preset: 'custom',
      height: 720,
      fps: 60,
      audio: false,
      preview: false,
    }
    expect(SHARE_OPTIONS.decode(SHARE_OPTIONS.encode(options))).toEqual(options)
    const window: ShareOptions = { ...DEFAULT_SHARE_OPTIONS, source: 'window' }
    expect(SHARE_OPTIONS.decode(SHARE_OPTIONS.encode(window))).toEqual(window)
  })

  test('a share captures a screen or window through the picker, or the chosen device', () => {
    expect(shareFrom(DEFAULT_SHARE_OPTIONS)).toEqual({ kind: 'screen' })
    expect(shareFrom({ ...DEFAULT_SHARE_OPTIONS, source: 'window', device: 'x' })).toEqual({
      kind: 'window',
    })
    expect(shareFrom({ ...DEFAULT_SHARE_OPTIONS, source: 'device', device: 'x' })).toEqual({
      kind: 'device',
      id: 'x',
    })
    expect(shareFrom({ ...DEFAULT_SHARE_OPTIONS, source: 'device' })).toEqual({
      kind: 'device',
      id: null,
    })
  })

  test('an unknown source reads as the defaults', () => {
    expect(
      SHARE_OPTIONS.decode(
        '{"v":1,"source":"phone","preset":"text","height":1080,"fps":30,"audio":true}'
      )
    ).toEqual(DEFAULT_SHARE_OPTIONS)
  })

  test('a setting saved without the preview and source choices shares previews of a screen', () => {
    expect(
      SHARE_OPTIONS.decode('{"v":1,"preset":"smooth","height":1080,"fps":30,"audio":false}')
    ).toEqual({ ...DEFAULT_SHARE_OPTIONS, preset: 'smooth', height: 1080, fps: 30, audio: false })
  })

  test('nothing saved, bad text and another version read as the defaults', () => {
    for (const raw of [null, 'x', '{}', '{"v":2,"preset":"text","height":1080,"fps":30}'])
      expect(SHARE_OPTIONS.decode(raw)).toEqual(DEFAULT_SHARE_OPTIONS)
    expect(
      SHARE_OPTIONS.decode('{"v":1,"preset":"huge","height":1080,"fps":30,"audio":true}')
    ).toEqual(DEFAULT_SHARE_OPTIONS)
  })

  test('numbers between the steps read as the step below', () => {
    expect(
      SHARE_OPTIONS.decode('{"v":1,"preset":"custom","height":1000,"fps":75,"audio":true}')
    ).toEqual({ ...DEFAULT_SHARE_OPTIONS, preset: 'custom', height: 720, fps: 60, audio: true })
  })
})
