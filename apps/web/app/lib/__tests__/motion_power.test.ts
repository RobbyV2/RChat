import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { motionPowerSource, type MotionPower } from '../platform/motion_power'

const device = () => {
  const page = Object.assign(new EventTarget(), { visibilityState: 'visible' })
  const connection = Object.assign(new EventTarget(), { saveData: false })
  const saving = Object.assign(new EventTarget(), { matches: false })
  const battery = Object.assign(new EventTarget(), { charging: false, level: 0.2 })
  const clock = new ManualTime()
  const power = motionPowerSource(
    () => ({ page, connection, saving, battery: async () => battery }),
    clock
  )
  return { page, connection, saving, battery, clock, power }
}

describe('live device policy', () => {
  test('views share a single foreground sample and the last one out releases it', () => {
    const { clock, power, page } = device()
    const states: MotionPower[] = []
    const stop = power.subscribe(() => states.push(power.snapshot()))
    const second = power.subscribe(() => {})
    expect(power.snapshot()).toBe('checking')
    expect(clock.pending).toBe(1)
    clock.advance(200)
    expect(clock.pending).toBe(0)
    page.visibilityState = 'hidden'
    page.dispatchEvent(new Event('visibilitychange'))
    expect(clock.pending).toBe(0)
    page.visibilityState = 'visible'
    page.dispatchEvent(new Event('visibilitychange'))
    expect(states).toEqual(['normal', 'hidden', 'checking'])
    stop()
    expect(clock.pending).toBe(1)
    second()
    expect(clock.pending).toBe(0)
    page.visibilityState = 'hidden'
    page.dispatchEvent(new Event('visibilitychange'))
    expect(power.snapshot()).toBe('checking')
  })

  test('each saving signal stands on its own, with no polling or stale frame', async () => {
    const { clock, power, connection, saving, battery } = device()
    const stop = power.subscribe(() => {})
    await clock.flush()
    clock.advance(200)
    expect(power.snapshot()).toBe('normal')
    battery.level = 0.19
    battery.dispatchEvent(new Event('levelchange'))
    expect(power.snapshot()).toBe('saving')
    connection.saveData = true
    connection.dispatchEvent(new Event('change'))
    battery.charging = true
    battery.dispatchEvent(new Event('chargingchange'))
    expect(power.snapshot()).toBe('saving')
    connection.saveData = false
    connection.dispatchEvent(new Event('change'))
    expect(power.snapshot()).toBe('checking')
    clock.advance(60)
    saving.matches = true
    saving.dispatchEvent(new Event('change'))
    expect(power.snapshot()).toBe('saving')
    expect(clock.pending).toBe(0)
    saving.matches = false
    saving.dispatchEvent(new Event('change'))
    clock.advance(200)
    expect(power.snapshot()).toBe('normal')
    expect(clock.pending).toBe(0)
    stop()
  })

  test('a capped display suppresses motion until a fresh foreground sample', () => {
    const { page, clock } = device()
    let gap = 34
    const power = motionPowerSource(() => ({ page }), {
      frame: fn => clock.after(gap, () => fn(clock.elapsed())),
    })
    const stop = power.subscribe(() => {})
    clock.advance(500)
    expect(power.snapshot()).toBe('saving')
    expect(clock.pending).toBe(0)
    page.visibilityState = 'hidden'
    page.dispatchEvent(new Event('visibilitychange'))
    gap = 16
    page.visibilityState = 'visible'
    page.dispatchEvent(new Event('visibilitychange'))
    clock.advance(200)
    expect(power.snapshot()).toBe('normal')
    stop()
  })

  test('connecting power can lift a frame cap without leaving the page', async () => {
    const { page, battery, clock } = device()
    let gap = 34
    const power = motionPowerSource(() => ({ page, battery: async () => battery }), {
      frame: fn => clock.after(gap, () => fn(clock.elapsed())),
    })
    const stop = power.subscribe(() => {})
    await clock.flush()
    clock.advance(500)
    expect(power.snapshot()).toBe('saving')
    gap = 16
    battery.charging = true
    battery.dispatchEvent(new Event('chargingchange'))
    expect(power.snapshot()).toBe('checking')
    clock.advance(200)
    expect(power.snapshot()).toBe('normal')
    expect(clock.pending).toBe(0)
    stop()
  })

  test('a blocked or late battery response cannot hold or restart the view', async () => {
    const { clock, battery } = device()
    battery.level = 0.05
    let reply!: (value: typeof battery) => void
    const delayed = new Promise<typeof battery>(resolve => (reply = resolve))
    let blocked = false
    const power = motionPowerSource(
      () => ({ battery: () => (blocked ? Promise.reject(new Error('blocked')) : delayed) }),
      clock
    )
    const stop = power.subscribe(() => {})
    await clock.flush()
    stop()
    blocked = true
    const next = power.subscribe(() => {})
    reply(battery)
    await clock.flush()
    battery.dispatchEvent(new Event('levelchange'))
    clock.advance(200)
    expect(power.snapshot()).toBe('normal')
    next()
  })
})
