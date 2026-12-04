import { create } from 'zustand'
import type { Cancel } from './clock'
import { time } from './platform/time'
import { CallMeter, type CallReading, type Signal } from './voice_stats'

// How the call this device is in is doing, read from its connections every few seconds while it
// runs. One call holds the media at a time, so one reading serves every view of it.

export const STATS_EVERY_MS = 2000

export interface CallStats {
  // The last reading; null before the first one, and outside a call.
  reading: CallReading | null
  signal: Signal | null
  // The call's recent round trips in ms, oldest first.
  pings: readonly number[]
}

const NONE: CallStats = { reading: null, signal: null, pings: [] }

export const useCallStats = create<CallStats>(() => NONE)

// Reads `stats` now and every `STATS_EVERY_MS` until the returned function is called.
export function watchCallStats(stats: () => Promise<[string, Iterable<unknown>][]>): Cancel {
  const meter = new CallMeter()
  let reading = false
  let stopped = false
  const read = async () => {
    if (reading || stopped) return
    reading = true
    try {
      const now = meter.take(await stats())
      if (!stopped)
        useCallStats.setState({ reading: now, signal: meter.signal(), pings: meter.history() })
    } catch {
      // The call went away while it was read.
    } finally {
      reading = false
    }
  }
  void read()
  const every = time().every(STATS_EVERY_MS, () => void read())
  return () => {
    stopped = true
    every()
    useCallStats.setState(NONE)
  }
}

export const msLabel = (value: number | null) => (value === null ? 'Measuring' : `${value} ms`)
export const lossLabel = (value: number | null) => (value === null ? 'Measuring' : `${value}%`)

// The words of a signal, for the icon's label.
export const signalLabel = (signal: Signal | null): string =>
  signal === null
    ? 'Measuring the connection'
    : {
        good: 'Good connection',
        fair: 'Fair connection',
        poor: 'Poor connection',
        bad: 'Bad connection',
      }[signal.tone]

// The points of a chart of `pings` in a box `width` by `height`, newest at the right edge.
export const pingChart = (pings: readonly number[], width: number, height: number): string => {
  if (pings.length < 2) return ''
  const top = Math.max(...pings, 1)
  const step = width / (pings.length - 1)
  return pings
    .map((ping, i) => `${(i * step).toFixed(1)},${(height - (ping / top) * height).toFixed(1)}`)
    .join(' ')
}
