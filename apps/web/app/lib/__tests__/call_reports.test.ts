import { expect, test } from 'bun:test'
import { CallReports, REPORT_TIME_MS, REPORT_WORKERS, type ReportSource } from '../call_reports'
import { testClock } from './helpers/test_clock'

const source = (name: string, read: ReportSource['read']): ReportSource => ({
  name,
  connection: {},
  read,
  current: () => true,
})

test('one stalled peer never holds back a room or accumulates pending reads', async () => {
  const clock = testClock()
  const reports = new CallReports()
  let reads = 0
  let answer!: (report: unknown[]) => void
  const stalled = source('jo', () => {
    reads++
    return new Promise<unknown[]>(resolve => {
      answer = resolve
    })
  })
  const room = [stalled, source('lee', async () => ['ok'])]
  const first = reports.sample(room)
  await clock.pass(REPORT_TIME_MS)
  expect(await first).toEqual([['lee', ['ok']]])
  expect(await reports.sample(room)).toEqual([['lee', ['ok']]])
  expect(reads).toBe(1)
  answer(['late'])
  await clock.pass(0)
  expect(clock.pending).toBe(0)
})

test('a large room reads in bounded batches and drops peers who left', async () => {
  const clock = testClock()
  const reports = new CallReports()
  let live = 0
  let peak = 0
  const room = Array.from({ length: 100 }, (_, i) =>
    source(String(i), async () => {
      live++
      peak = Math.max(peak, live)
      await Promise.resolve()
      live--
      return [i]
    })
  )
  const first = reports.sample(room)
  room[1].current = () => false
  const result = await first
  expect(peak).toBe(REPORT_WORKERS)
  expect(result).toHaveLength(99)
  expect(result[1]).toEqual(['2', [2]])
  expect(clock.pending).toBe(0)
})

test('cancelling a call clears the reporting deadline immediately', async () => {
  const clock = testClock()
  const reports = new CallReports()
  const pending = reports.sample([source('jo', () => new Promise(() => {}))])
  reports.cancel()
  expect(await pending).toEqual([])
  expect(clock.pending).toBe(0)
})
