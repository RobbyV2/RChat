import { describe, expect, test } from 'bun:test'
import { Gate, GATE, thresholdOf } from '../../../public/worklets/mic_gate.js'

const RATE = 48_000
// Equal to within a millionth of the larger value.
const near = (a: number, b: number) => Math.abs(a - b) <= Math.max(Math.abs(a), Math.abs(b)) * 1e-6
const BLOCK = 128

// A tone of `rms` loudness for `ms`, as blocks.
const tone = (rms: number, ms: number, start = 0): Float32Array[] => {
  const frames = Math.round((ms / 1000) * RATE)
  const blocks: Float32Array[] = []
  for (let at = 0; at < frames; at += BLOCK) {
    const block = new Float32Array(BLOCK)
    for (let i = 0; i < BLOCK; i++)
      block[i] = rms * Math.SQRT2 * Math.sin((2 * Math.PI * 440 * (start + at + i)) / RATE)
    blocks.push(block)
  }
  return blocks
}

const rmsOf = (blocks: Float32Array[]) => {
  let sum = 0
  let count = 0
  for (const block of blocks)
    for (const sample of block) {
      sum += sample * sample
      count += 1
    }
  return Math.sqrt(sum / Math.max(1, count))
}

// Runs `blocks` through `gate`: what comes out, and whether the gate was open after each block.
const run = (gate: Gate, blocks: Float32Array[]) => {
  const out: Float32Array[] = []
  const open: boolean[] = []
  for (const block of blocks) {
    const output = new Float32Array(block.length)
    open.push(gate.block(block, output).open)
    out.push(output)
  }
  return { out, open }
}

describe('the sensitivity slider', () => {
  test('runs from the lowest threshold through the default to the highest', () => {
    expect(near(thresholdOf(0), GATE.minRms)).toBe(true)
    expect(near(thresholdOf(50), GATE.defaultRms)).toBe(true)
    expect(near(thresholdOf(100), GATE.maxRms)).toBe(true)
    expect(near(thresholdOf(25), Math.sqrt(GATE.minRms * GATE.defaultRms))).toBe(true)
    expect(near(thresholdOf(75), (GATE.defaultRms + GATE.maxRms) / 2)).toBe(true)
  })

  test('a level outside it reads as its nearest end, and nonsense as the default', () => {
    expect(thresholdOf(-5)).toBe(thresholdOf(0))
    expect(thresholdOf(500)).toBe(thresholdOf(100))
    expect(thresholdOf(Number.NaN)).toBe(thresholdOf(50))
  })
})

describe('a manual gate', () => {
  const manual = () => new Gate(RATE, { apply: true, auto: false, threshold: thresholdOf(50) })

  test('lets speech through from its first sample and fades the room out', () => {
    const gate = manual()
    const room = run(gate, tone(0.001, 400))
    expect(room.open.at(-1)).toBe(false)
    expect(rmsOf(room.out.slice(-20))).toBeLessThan(0.00002)
    const speech = run(gate, tone(0.05, 300))
    expect(speech.open[0]).toBe(true)
    // The word arrives a lookahead later, with the gate already open: nothing of it is lost.
    const heard = rmsOf(speech.out.slice(8))
    expect(heard).toBeGreaterThan(0.045)
    expect(heard).toBeLessThan(0.055)
  })

  test('stays open through the release time after speech, then closes', () => {
    const gate = manual()
    run(gate, tone(0.05, 200))
    const after = run(gate, tone(0.0005, 400))
    const closedAt = after.open.indexOf(false)
    const ms = (closedAt * BLOCK * 1000) / RATE
    expect(ms).toBeGreaterThanOrEqual(GATE.releaseMs)
    expect(ms).toBeLessThan(GATE.releaseMs + 40)
    expect(after.open.at(-1)).toBe(false)
  })

  test('a threshold changed while it runs applies from the next block', () => {
    const gate = manual()
    run(gate, tone(0.004, 400))
    expect(gate.level.open).toBe(false)
    gate.configure({ apply: true, auto: false, threshold: thresholdOf(20) })
    expect(run(gate, tone(0.004, 50, 19_200)).open.at(-1)).toBe(true)
  })
})

describe('an automatic gate', () => {
  test('learns the room, then opens only for what stands out of it', () => {
    const gate = new Gate(RATE, { apply: true, auto: true, threshold: 0 })
    const learning = run(gate, tone(0.002, 200))
    expect(learning.open.every(Boolean)).toBe(true)
    const room = run(gate, tone(0.002, 2500, 9600))
    expect(room.open.at(-1)).toBe(false)
    expect(gate.level.threshold).toBeGreaterThan(0.002)
    expect(gate.level.threshold).toBeLessThan(0.02)
    expect(run(gate, tone(0.03, 100)).open.at(-1)).toBe(true)
  })

  test('a silent room keeps the threshold at the bottom of its range', () => {
    const gate = new Gate(RATE, { apply: true, auto: true, threshold: 0 })
    run(gate, tone(0, 1000))
    expect(gate.level.threshold).toBeGreaterThanOrEqual(GATE.autoMinRms)
    expect(gate.level.threshold).toBeLessThan(GATE.autoMinRms * 2)
  })
})

describe('a gate that is off', () => {
  test('passes everything, a lookahead later', () => {
    const gate = new Gate(RATE, { apply: false, auto: false, threshold: thresholdOf(100) })
    const quiet = run(gate, tone(0.0005, 300))
    expect(quiet.open.every(Boolean)).toBe(true)
    expect(Math.abs(rmsOf(quiet.out.slice(8)) - 0.0005)).toBeLessThan(0.00002)
  })

  test('samples that are not numbers pass as silence', () => {
    const gate = new Gate(RATE, { apply: false, auto: false, threshold: 0 })
    const bad = new Float32Array(BLOCK).fill(Number.NaN)
    const { out } = run(gate, [bad, bad, bad, bad, bad, bad, bad, bad])
    expect(out.every(block => block.every(sample => sample === 0))).toBe(true)
  })
})
