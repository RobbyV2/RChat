import { describe, expect, test } from 'bun:test'
import { FEED, Feed } from '../../../public/worklets/pcm_feed.js'

const chunk = (frames: number, left: number, right = left) => {
  const samples = new Int16Array(frames * 2)
  for (let i = 0; i < frames; i++) {
    samples[2 * i] = left
    samples[2 * i + 1] = right
  }
  return samples.buffer
}

const pull = (feed: Feed, frames = 128) => {
  const [left, right] = [new Float32Array(frames), new Float32Array(frames)]
  feed.pull(left, right)
  return [left, right]
}

describe('the share audio feed', () => {
  test('waits for a little sound, then plays both channels in order', () => {
    const feed = new Feed()
    feed.push(chunk(FEED.startFrames - 1, 16384, -16384))
    expect(pull(feed)[0].every(v => v === 0)).toBe(true)
    feed.push(chunk(1, 8192))
    const [left, right] = pull(feed)
    expect(left[0]).toBe(0.5)
    expect(right[0]).toBe(-0.5)
    expect(feed.size).toBe(FEED.startFrames - 128)
  })

  test('runs dry into silence and waits again before playing', () => {
    const feed = new Feed()
    feed.push(chunk(FEED.startFrames, 16384))
    for (let i = 0; i < FEED.startFrames / 128; i++) pull(feed)
    expect(feed.size).toBe(0)
    expect(feed.playing).toBe(false)
    feed.push(chunk(256, 16384))
    expect(pull(feed)[0].every(v => v === 0)).toBe(true)
  })

  test('keeps only the newest frames when the page falls behind', () => {
    const feed = new Feed()
    feed.push(chunk(FEED.maxFrames, 1000))
    feed.push(chunk(128, 16384))
    expect(feed.size).toBe(FEED.maxFrames)
    for (let i = 0; i < (FEED.maxFrames - 128) / 128; i++) pull(feed)
    expect(pull(feed)[0][0]).toBe(0.5)
  })
})
