import { describe, expect, test } from 'bun:test'
import { PREVIEW, PreviewPicture, PreviewTurn, previewAsked, previewBudget } from '../share_preview'
import { testClock } from './helpers/test_clock'

const receiver = {} as RTCRtpReceiver

describe('a preview request', () => {
  test('names a share by its id, and nothing else', () => {
    expect(previewAsked('0123456789abcdef')).toBe('0123456789abcdef')
    for (const bad of [null, undefined, 7, '', 'abc', '0123456789ABCDEF', '0123456789abcdef0'])
      expect(previewAsked(bad)).toBeNull()
  })

  test('the picture sent is small and slow, whatever the capture', () => {
    expect(previewBudget(1080)).toEqual({
      bitrate: 150_000,
      fps: 5,
      degradation: 'maintain-framerate',
      scale: 6,
    })
    expect(previewBudget(180).scale).toBe(1)
    expect(previewBudget(90).scale).toBe(1)
    expect(previewBudget(undefined).scale).toBe(1)
  })
})

describe("the sharer's turn for one person", () => {
  test('a preview runs for a moment, and the next one waits for the gap', async () => {
    const clock = testClock()
    const turn = new PreviewTurn()
    let ended = 0
    expect(turn.start(() => ended++)).toBe(true)
    expect(turn.sending).toBe(true)
    expect(turn.start(() => ended++)).toBe(false)
    await clock.pass(PREVIEW.burstMs)
    expect([turn.sending, ended]).toEqual([false, 1])
    expect(turn.start(() => ended++)).toBe(false)
    await clock.pass(PREVIEW.gapMs - PREVIEW.burstMs)
    expect(turn.start(() => ended++)).toBe(true)
    turn.end()
    await clock.pass(PREVIEW.burstMs)
    expect([turn.sending, ended]).toEqual([false, 1])
    expect(turn.start(() => ended++)).toBe(false)
    turn.reset()
    expect(turn.start(() => ended++)).toBe(true)
    turn.reset()
    expect(turn.sending).toBe(false)
  })
})

describe("the receiver's picture of a share", () => {
  const world = (grab: () => Promise<Blob | null>) => {
    const asked: string[] = []
    let changed = 0
    return {
      asked,
      changes: () => changed,
      deps: {
        ask: (share: string) => void asked.push(share),
        receiver: () => receiver,
        changed: () => void changed++,
        grab: (_receiver: RTCRtpReceiver, asked: () => void) => {
          asked()
          return grab()
        },
        random: () => 0.5,
      },
    }
  }
  const picture = () => new Blob(['frame'], { type: 'image/jpeg' })

  test('following a share asks at once, keeps the frame that comes and asks again later', async () => {
    const clock = testClock()
    const w = world(() => Promise.resolve(picture()))
    const kept = new PreviewPicture()
    expect(kept.of('a'.repeat(16))).toBeNull()
    kept.follow('a'.repeat(16), w.deps)
    expect(w.asked).toEqual(['a'.repeat(16)])
    await clock.pass(0)
    const first = kept.of('a'.repeat(16))
    expect(first?.startsWith('blob:')).toBe(true)
    expect(kept.of('b'.repeat(16))).toBeNull()
    expect(w.changes()).toBe(1)
    kept.follow('a'.repeat(16), w.deps)
    expect(w.asked).toHaveLength(1)
    await clock.pass(PREVIEW.everyMs + PREVIEW.jitterMs / 2)
    expect(w.asked).toHaveLength(2)
    expect(kept.of('a'.repeat(16))).not.toBe(first)
    kept.clear()
  })

  test('no frame leaves the picture as it was, and another share starts over', async () => {
    const clock = testClock()
    let frames: (Blob | null)[] = [picture(), null]
    const w = world(() => Promise.resolve(frames.shift() ?? null))
    const kept = new PreviewPicture()
    kept.follow('a'.repeat(16), w.deps)
    await clock.pass(0)
    const first = kept.of('a'.repeat(16))
    await clock.pass(PREVIEW.everyMs + PREVIEW.jitterMs / 2)
    expect(kept.of('a'.repeat(16))).toBe(first)
    frames = [picture()]
    kept.follow('b'.repeat(16), w.deps)
    expect(kept.of('a'.repeat(16))).toBeNull()
    expect(kept.of('b'.repeat(16))).toBeNull()
    await clock.pass(0)
    expect(kept.of('b'.repeat(16))?.startsWith('blob:')).toBe(true)
    kept.clear()
  })

  test('a share that is no longer followed drops its picture and a frame that comes late', async () => {
    const clock = testClock()
    let deliver: (frame: Blob) => void = () => {}
    const w = world(() => new Promise<Blob | null>(done => (deliver = done)))
    const kept = new PreviewPicture()
    kept.follow('a'.repeat(16), w.deps)
    kept.follow(null, w.deps)
    deliver(picture())
    await clock.pass(0)
    expect(kept.of('a'.repeat(16))).toBeNull()
    await clock.pass(PREVIEW.everyMs + PREVIEW.jitterMs)
    expect(w.asked).toHaveLength(1)
  })
})
