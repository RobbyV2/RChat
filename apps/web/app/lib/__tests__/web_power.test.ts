import { expect, test } from 'bun:test'
import { webPower } from '../platform/web_power'

const cell = () => Object.assign(new EventTarget(), { level: 0.2, charging: false })

test('power is observed on demand and only a change of decision is published', async () => {
  const connection = Object.assign(new EventTarget(), { saveData: false })
  const battery = cell()
  let reads = 0
  const power = webPower(() => ({
    connection,
    getBattery: async () => {
      reads++
      return battery
    },
  }))
  expect(reads).toBe(0)
  const changes: boolean[] = []
  const off = power.subscribe(() => changes.push(power.lowPower()))
  const other = power.subscribe(() => {})
  await Promise.resolve()
  expect(reads).toBe(1)
  expect(power.lowPower()).toBe(false)
  battery.level = 0.19
  battery.dispatchEvent(new Event('levelchange'))
  connection.saveData = true
  connection.dispatchEvent(new Event('change'))
  battery.charging = true
  battery.dispatchEvent(new Event('chargingchange'))
  other()
  connection.saveData = false
  connection.dispatchEvent(new Event('change'))
  off()
  battery.charging = false
  battery.dispatchEvent(new Event('chargingchange'))
  expect(changes).toEqual([true, false])
  expect(power.lowPower()).toBe(false)
})

test('a late low charge result cannot affect a new subscription', async () => {
  const old = cell()
  old.level = 0.05
  let finish!: (battery: ReturnType<typeof cell>) => void
  const pending = new Promise<ReturnType<typeof cell>>(resolve => {
    finish = resolve
  })
  let first = true
  const power = webPower(() => ({ getBattery: () => (first ? pending : Promise.resolve(cell())) }))
  power.subscribe(() => {})()
  first = false
  const stop = power.subscribe(() => {})
  finish(old)
  await Promise.resolve()
  expect(power.lowPower()).toBe(false)
  stop()
})

test('Save-Data works without access to battery status', async () => {
  const connection = Object.assign(new EventTarget(), { saveData: true })
  const power = webPower(() => ({
    connection,
    getBattery: async () => {
      throw new Error('permission denied')
    },
  }))
  const stop = power.subscribe(() => {})
  await Promise.resolve()
  expect(power.lowPower()).toBe(true)
  stop()
})
