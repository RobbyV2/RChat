import { describe, expect, test } from 'bun:test'
import { exportName, exportPath, rangeProblem, utcDay } from '../admin_compliance'

describe('compliance export', () => {
  test('a range is at most 366 days, first day first', () => {
    expect(rangeProblem('2026-01-01', '2026-01-01')).toBeNull()
    expect(rangeProblem('2026-01-01', '2027-01-01')).toBeNull()
    expect(rangeProblem('2026-01-01', '2027-01-02')).toBe('Pick a range of at most 366 days')
    expect(rangeProblem('2026-01-02', '2026-01-01')).toBe('The first day comes after the last')
  })

  test('days must be real YYYY-MM-DD days', () => {
    expect(rangeProblem('', '2026-01-01')).toBe('Pick both days')
    expect(rangeProblem('2026-02-30', '2026-03-01')).toBe('Pick both days')
    expect(rangeProblem('26-1-1', '2026-03-01')).toBe('Pick both days')
  })

  test('the address and the file name carry the days', () => {
    expect(exportPath('2026-01-01', '2026-01-31')).toBe(
      '/admin/e2ee/compliance/export?from=2026-01-01&to=2026-01-31'
    )
    expect(exportName('2026-01-01', '2026-01-31')).toBe('compliance-2026-01-01-2026-01-31.jsonl')
    expect(utcDay(Date.UTC(2026, 11, 2, 23, 30))).toBe('2026-12-02')
  })
})
