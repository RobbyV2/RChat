import { describe, expect, test } from 'bun:test'
import { HOLD_MS, RETRY_MS, TransportHold, transportFor, type TransportInput } from '../sfu/switch'

const call = (x: Partial<TransportInput>): TransportInput => ({
  count: 3,
  at: 5,
  sfu: true,
  peersOk: [true, true],
  e2ee: 'none',
  e2eeOk: true,
  ...x,
})

describe('transportFor', () => {
  test('the table', () => {
    expect(transportFor(call({ count: 3 }))).toBe('mesh')
    expect(transportFor(call({ count: 5 }))).toBe('mesh')
    expect(transportFor(call({ count: 6, peersOk: Array(5).fill(true) }))).toBe('sfu')
    expect(transportFor(call({ count: 6, peersOk: [true, true, false, true, true] }))).toBe(
      'hybrid'
    )
    expect(transportFor(call({ count: 6, e2ee: 'required', e2eeOk: false }))).toBe('mesh')
    expect(transportFor(call({ count: 6, e2ee: 'required', e2eeOk: true }))).toBe('sfu')
    expect(transportFor(call({ count: 6, sfu: false }))).toBe('mesh')
    expect(transportFor(call({ count: 6, peersOk: Array(5).fill(false) }))).toBe('mesh')
  })
})

describe('TransportHold', () => {
  test('the first move is at once, later ones wait until the wish held', () => {
    const h = new TransportHold()
    expect(h.decide(true, 0)).toBe(true)
    expect(h.decide(false, 1000)).toBe(true)
    expect(h.wakeAt(false, 1000)).toBe(1000 + HOLD_MS)
    expect(h.decide(true, 2000)).toBe(true)
    expect(h.wakeAt(true, 2000)).toBeNull()
    expect(h.decide(false, 3000)).toBe(true)
    expect(h.decide(false, 3000 + HOLD_MS - 1)).toBe(true)
    expect(h.decide(false, 3000 + HOLD_MS)).toBe(false)
  })

  test('a failed server is not tried again for a while', () => {
    const h = new TransportHold()
    h.decide(true, 0)
    h.failed(100)
    expect(h.using).toBe(false)
    expect(h.decide(true, 200)).toBe(false)
    expect(h.wakeAt(true, 200)).toBe(100 + RETRY_MS)
    expect(h.decide(true, 100 + RETRY_MS)).toBe(true)
  })
})
