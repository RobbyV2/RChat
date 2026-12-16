import { describe, expect, test } from 'bun:test'
import type { Check } from '../trust/checks'
import {
  ASK_AFTER,
  CHECK_LEAD,
  PROXY_PARTS,
  checkLine,
  checkShown,
  lastCheckLine,
  leftMs,
  shortWords,
  slowTitle,
  solverLine,
  tokenLine,
} from '../trust/view'

const check = (over: Partial<Check> = {}): Check => ({
  id: 1,
  origin: 'https://chat.example.com',
  account: 'alice2',
  kind: 'general',
  priority: 'foreground',
  estimateMs: 4000,
  startedAt: 1000,
  progress: 0,
  cancel: () => {},
  ...over,
})

describe('what the screens say about a check', () => {
  test('a check shows when it is expected to take, or has taken, a moment', () => {
    expect(checkShown(check({ estimateMs: 400 }), 1200)).toBe(false)
    expect(checkShown(check({ estimateMs: 400 }), 2600)).toBe(true)
    expect(checkShown(check({ estimateMs: 1500 }), 1000)).toBe(true)
  })

  test('what is left follows the estimate, then how far the check got', () => {
    expect(leftMs(check(), 2000)).toBe(3000)
    expect(leftMs(check({ progress: 0.5 }), 3000)).toBe(2000)
    expect(leftMs(check(), 9000)).toBe(0)
  })

  test('the line names the account only when there are several', () => {
    expect(CHECK_LEAD).toBe('Checking this device')
    expect(checkLine(check(), 1000, 1)).toEqual({ account: null, rest: ', about 4 s' })
    expect(checkLine(check(), 1000, 2)).toEqual({ account: 'alice2', rest: ', about 4 s' })
    expect(checkLine(check({ account: null }), 1000, 3).account).toBeNull()
  })

  test('times are words, never a number of tries', () => {
    expect(shortWords(400)).toBe('under a second')
    expect(shortWords(4000)).toBe('about 4 s')
    expect(shortWords(1000)).toBe('about 1 s')
    expect(shortWords(90_000)).toBe('about 2 min')
    expect(slowTitle(60_000)).toBe('This check takes about 1 minute on this device.')
    expect(slowTitle(45_000)).not.toMatch(/tries|work/)
  })
})

describe('what the settings say', () => {
  const NOW = 1_800_000_000_000
  test('a token: how long it is valid for, none yet, or not needed', () => {
    expect(tokenLine({ wanted: false, expiresAt: null, serverNow: NOW })).toBe(
      'Not needed on this instance'
    )
    expect(tokenLine({ wanted: true, expiresAt: null, serverNow: NOW })).toBe('None yet')
    expect(tokenLine({ wanted: true, expiresAt: NOW / 1000 - 1, serverNow: NOW })).toBe('None yet')
    expect(tokenLine({ wanted: true, expiresAt: NOW / 1000 + 11.5 * 3600, serverNow: NOW })).toBe(
      'Valid for 11 hours'
    )
    expect(tokenLine({ wanted: true, expiresAt: NOW / 1000 + 3600, serverNow: NOW })).toBe(
      'Valid for 1 hour'
    )
    expect(tokenLine({ wanted: true, expiresAt: NOW / 1000 + 90, serverNow: NOW })).toBe(
      'Valid for 1 minute'
    )
    expect(tokenLine({ wanted: true, expiresAt: NOW / 1000 + 20, serverNow: NOW })).toBe(
      'Valid for 1 minute'
    )
  })

  test('the device: the last check and the solver', () => {
    expect(lastCheckLine(null)).toBeNull()
    expect(lastCheckLine(412)).toBe('The last check took 0.4 s on this device.')
    expect(lastCheckLine(31_400)).toBe('The last check took 31 s on this device.')
    expect(solverLine(null)).toBeNull()
    expect(solverLine('wasm-workers')).toBe('Solver: fast')
    expect(solverLine('js-main')).toBe('Solver: compatible')
  })

  test('copy is plain: no dashes of the long kind, and the app is never named', () => {
    for (const text of [ASK_AFTER, ...PROXY_PARTS, CHECK_LEAD])
      expect([text.includes('—'), /rchat/i.test(text)]).toEqual([false, false])
  })
})
