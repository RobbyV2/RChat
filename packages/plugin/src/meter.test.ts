import { expect, test } from 'bun:test'
import { PluginBudgetError, PluginMeter } from './meter'

test('meter accounts for calls and encoded bytes', () => {
  const meter = new PluginMeter({ calls: 2, bytes: 5 })

  meter.consume(2)
  expect(meter.used()).toEqual({ calls: 1, bytes: 2 })
  meter.consume(3)
  expect(meter.used()).toEqual({ calls: 2, bytes: 5 })

  expect(() => meter.consume(0)).toThrowError(PluginBudgetError)
  expect(() => meter.consume(0)).toThrow('plugin calls budget exceeded')
  expect(meter.used()).toEqual({ calls: 2, bytes: 5 })
})

test('meter rejects a byte overrun without mutating usage', () => {
  const meter = new PluginMeter({ calls: 3, bytes: 4 })
  meter.consume(3)

  expect(() => meter.consume(2)).toThrow('plugin bytes budget exceeded')
  expect(meter.used()).toEqual({ calls: 1, bytes: 3 })
})

test('meter validates non-negative safe integer budgets and usage', () => {
  expect(() => new PluginMeter({ calls: -1, bytes: 1 })).toThrow(PluginBudgetError)
  expect(() => new PluginMeter({ calls: 1.5, bytes: 1 })).toThrow(PluginBudgetError)
  expect(() => new PluginMeter({ calls: 1, bytes: Number.NaN })).toThrow(PluginBudgetError)

  const meter = new PluginMeter({ calls: 1, bytes: 10 })
  expect(() => meter.consume(-1)).toThrow('plugin bytes budget exceeded')
  expect(() => meter.consume(1.5)).toThrow('plugin bytes budget exceeded')
  expect(meter.used()).toEqual({ calls: 0, bytes: 0 })
})

test('reset returns the meter to its configured budget', () => {
  const meter = new PluginMeter({ calls: 1, bytes: 2 })
  meter.consume(2)
  meter.reset()
  expect(meter.used()).toEqual({ calls: 0, bytes: 0 })
  meter.consume(1)
  expect(meter.used()).toEqual({ calls: 1, bytes: 1 })
})
