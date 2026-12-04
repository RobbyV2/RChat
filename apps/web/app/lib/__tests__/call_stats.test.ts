import { describe, expect, test } from 'bun:test'
import {
  lossLabel,
  msLabel,
  pingChart,
  signalLabel,
  STATS_EVERY_MS,
  useCallStats,
  watchCallStats,
} from '../call_stats'
import { testClock } from './helpers/test_clock'

const report = (rtt: number) => [
  { id: 'T', type: 'transport', selectedCandidatePairId: 'P' },
  { id: 'P', type: 'candidate-pair', currentRoundTripTime: rtt },
]

describe('watching a call', () => {
  test('reads at once and every few seconds, and clears when it stops', async () => {
    const clock = testClock()
    const rtts = [0.02, 0.03, 0.2]
    let reads = 0
    const stop = watchCallStats(() => {
      reads += 1
      return Promise.resolve([['bob', report(rtts.shift() ?? 0.02)]])
    })
    await clock.pass(0)
    expect(reads).toBe(1)
    expect(useCallStats.getState().reading?.ping).toBe(20)
    expect(useCallStats.getState().signal).toEqual({ bars: 4, tone: 'good', usual: 20 })
    await clock.pass(STATS_EVERY_MS)
    await clock.pass(STATS_EVERY_MS)
    expect(reads).toBe(3)
    expect(useCallStats.getState().pings).toEqual([20, 30, 200])
    expect(useCallStats.getState().signal?.bars).toBe(2)
    stop()
    expect(useCallStats.getState()).toEqual({ reading: null, signal: null, pings: [] })
    await clock.pass(STATS_EVERY_MS * 2)
    expect(reads).toBe(3)
  })

  test('a reading that fails or comes after the stop changes nothing', async () => {
    const clock = testClock()
    let deliver: (links: [string, Iterable<unknown>][]) => void = () => {}
    let fail = true
    const stop = watchCallStats(() =>
      fail ? Promise.reject(new Error('gone')) : new Promise(done => (deliver = done))
    )
    await clock.pass(0)
    expect(useCallStats.getState().reading).toBeNull()
    fail = false
    await clock.pass(STATS_EVERY_MS)
    stop()
    deliver([['bob', report(0.05)]])
    await clock.pass(0)
    expect(useCallStats.getState().reading).toBeNull()
  })
})

describe('what the details say', () => {
  test('values read in ms and percent, and as measuring before they are known', () => {
    expect([msLabel(23), msLabel(null)]).toEqual(['23 ms', 'Measuring'])
    expect([lossLabel(1.5), lossLabel(0), lossLabel(null)]).toEqual(['1.5%', '0%', 'Measuring'])
  })

  test('the signal has a name', () => {
    expect(signalLabel(null)).toBe('Measuring the connection')
    expect(signalLabel({ bars: 4, tone: 'good', usual: 20 })).toBe('Good connection')
    expect(signalLabel({ bars: 1, tone: 'bad', usual: 20 })).toBe('Bad connection')
  })

  test('the chart spans its box, the highest round trip at the top', () => {
    expect(pingChart([], 100, 20)).toBe('')
    expect(pingChart([40], 100, 20)).toBe('')
    expect(pingChart([20, 40, 10], 100, 20)).toBe('0.0,10.0 50.0,0.0 100.0,15.0')
  })
})
