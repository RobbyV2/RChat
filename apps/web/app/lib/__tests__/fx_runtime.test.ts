import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { dayNum } from '../fx/astro'
import type { MotionChoice } from '../fx/gate'
import { COMPACT, DESKTOP, PREROLL_FRAMES } from '../fx/particles'
import { burstAt, program, type Area, type Today } from '../fx/program'
import { FxRuntime, RAIN_COOLDOWN, type FxEnvironment } from '../fx/runtime'
import { activeSeasons } from '../fx/seasons'
import { device } from './fx_canvas'

const day = dayNum(2026, 10, 31)
const today: Today = {
  day,
  hemisphere: 'north',
  active: activeSeasons(day, 'north'),
  excluded: new Set(),
}
const preroll = PREROLL_FRAMES * 16
const box = { left: 100, top: 200, width: 360, height: 400, visible: 1, empty: true }
const burst = { kind: 'moments', effect: 'confetti' } as const

function rig(compact = false, data = new Map<string, string>(), interval = 16, start?: number) {
  const time = new ManualTime(start)
  time.frame = fn => time.after(interval, () => fn(time.elapsed()))
  const sprites = device(['🎃', '🎉', '👻', '⭐', '✨'])
  const surfaces = device([])
  const reads = { screen: 0, ink: 0, bounds: 0 }
  const policy = {
    instanceOn: true,
    prefsOn: true,
    kindOn: true,
    pageVisible: true,
    sharingScreen: false,
    reducedMotion: false,
    lowPower: false,
    motion: 'device' as MotionChoice,
  }
  const env: FxEnvironment = {
    time,
    tab: {
      getItem: key => data.get(key) ?? null,
      setItem: (key, value) => {
        data.set(key, value)
      },
      removeItem: key => {
        data.delete(key)
      },
    },
    sprite: sprites.factory,
    screen() {
      reads.screen++
      return {
        compact,
        dpr: 3,
        get ink() {
          reads.ink++
          return '#000'
        },
      }
    },
    input: () => policy,
    today: () => today,
    changed: () => {},
  }
  const runtime = new FxRuntime(env)
  const mount = (area: Area = 'home', overrides = {}) => {
    const bounds = { ...box, placeOn: true, removed: 0, ...overrides }
    const handle = runtime.mount({
      area,
      placeOn: () => bounds.placeOn,
      bounds() {
        reads.bounds++
        return bounds
      },
      attach: () =>
        Object.assign(surfaces.factory(), {
          remove() {
            bounds.removed++
          },
        }),
    })
    return { handle, bounds }
  }
  return { time, runtime, policy, data, surfaces, sprites, mount, reads, env }
}

describe('one runtime for a tab', () => {
  test('denied, duplicate and out-of-season requests avoid screen and layout reads', () => {
    const { time, mount, reads, env, policy } = rig()
    const { handle } = mount()
    policy.pageVisible = false
    expect(handle.play(burst)).toBe(false)
    policy.pageVisible = true
    policy.reducedMotion = true
    expect(handle.play(burst)).toBe(false)
    policy.reducedMotion = false
    env.today = () => ({ ...today, active: [] })
    expect(handle.maybeRain()).toBe(false)
    expect(reads).toEqual({ screen: 0, ink: 0, bounds: 0 })
    expect(time.pending).toBe(0)

    expect(handle.play(burst)).toBe(true)
    expect(handle.play(burst)).toBe(false)
    expect(reads).toEqual({ screen: 1, ink: 0, bounds: 1 })
    time.advance(preroll)
    expect(handle.play(burst)).toBe(false)
    expect(reads).toEqual({ screen: 2, ink: 1, bounds: 2 })
    handle.stop()
    expect(handle.play(burst)).toBe(true)
    expect(reads).toEqual({ screen: 3, ink: 1, bounds: 3 })
    handle.release()
    expect(time.pending).toBe(0)
  })

  test('static pictures paint both fades but leave an unchanged canvas alone', () => {
    const { time, mount, policy, surfaces } = rig()
    policy.reducedMotion = true
    policy.motion = 'still'
    const { handle, bounds } = mount()
    expect(handle.play(burst)).toBe(true)
    time.advance(preroll + 400)
    const { ops } = surfaces.made[0]
    const paints = () => ops.filter(([name]) => name === 'clearRect').length
    const fadeIn = paints()
    expect(fadeIn).toBeGreaterThan(1)
    time.advance(2200)
    expect(paints()).toBe(fadeIn)
    time.advance(450)
    expect(paints()).toBeGreaterThan(fadeIn)
    expect(bounds.removed).toBe(1)
    expect(time.pending).toBe(0)
  })

  test('a hidden or reduced-motion tab cancels queued rain even if frames are suspended', () => {
    for (const change of [{ pageVisible: false }, { reducedMotion: true }]) {
      const { runtime, time, policy, surfaces, mount } = rig()
      expect(mount().handle.maybeRain()).toBe(true)
      Object.assign(policy, change)
      runtime.stopAll(true)
      expect(time.pending).toBe(0)
      policy.pageVisible = true
      policy.reducedMotion = false
      time.advance(preroll + 100)
      expect(surfaces.made).toHaveLength(0)
    }
  })

  test('an initial transform calibrates before moving, sharing the canvas frame and cancellation', () => {
    let starts = 0
    for (const interval of [34, 16]) {
      const { runtime, time, surfaces, mount } = rig(false, new Map(), interval)
      const play = () =>
        runtime.whenMoving('eggs', () => {
          starts++
        })
      expect(play()).toBe(true)
      expect(play()).toBe(false)
      runtime.stopAll()
      expect(time.pending).toBe(0)
      expect(play()).toBe(true)
      mount().handle.play(burst)
      expect(time.pending).toBe(1)
      time.advance(interval * PREROLL_FRAMES - 1)
      expect(surfaces.made).toHaveLength(0)
      expect(starts).toBe(0)
      time.advance(1)
      expect(starts).toBe(interval === 16 ? 1 : 0)
      runtime.dispose()
      expect(time.pending).toBe(0)
    }
  })

  test('a static canvas cannot start its moving companion', () => {
    const { time, policy, mount, surfaces } = rig()
    policy.lowPower = true
    let moved = false
    const { handle } = mount()
    expect(
      handle.play(burst, () => {
        moved = true
      })
    ).toBe(true)
    time.advance(preroll)
    expect(surfaces.made).toHaveLength(1)
    expect(moved).toBe(false)
    handle.release()
  })

  test('party drift lasts exactly as long as its host, even after an early stop', () => {
    const { time, mount } = rig()
    const { handle } = mount()
    const events: (number | string)[] = []
    handle.play({ kind: 'manual', effect: 'party' }, duration => {
      events.push(duration)
      return () => {
        events.push('stop')
      }
    })
    expect(events).toEqual([])
    time.advance(preroll + 130)
    handle.stop()
    handle.release()
    expect(events).toEqual([5000, 'stop'])
  })

  test('only the digital rain uses the green text ink', () => {
    const { time, sprites, mount } = rig()
    const { handle } = mount()
    handle.play({ kind: 'eggs', effect: 'digital' })
    time.advance(preroll)
    const ink = sprites.made.flatMap(c => c.ops.filter(op => op[0] === 'fillText').map(op => op[3]))
    expect(ink.length).toBeGreaterThan(0)
    expect(ink.every(color => color === '#16b864')).toBe(true)
  })

  test('no canvas or work until asked, no pixels during pre-roll, released on idle', () => {
    const { time, mount, surfaces, sprites, runtime } = rig()
    const { handle, bounds } = mount()
    expect(time.pending).toBe(0)
    expect(handle.maybeRain()).toBe(true)
    time.advance(preroll - 1)
    expect(time.pending).toBe(1)
    expect(sprites.made).toHaveLength(0)
    expect(surfaces.made).toHaveLength(0)
    time.advance(1)
    expect(sprites.made.length).toBeGreaterThan(0)
    expect(surfaces.made).toHaveLength(1)
    const canvas = surfaces.made[0]
    expect(canvas.ops).toHaveLength(0)
    time.advance(16)
    expect(canvas.ops[0][0]).toBe('setTransform')
    time.advance(5000)
    expect([time.pending, bounds.removed, canvas.width, canvas.height]).toEqual([0, 1, 0, 0])
    runtime.dispose()
    expect(sprites.made.every(c => !c.width && !c.height)).toBe(true)
    expect(handle.maybeRain(true)).toBe(false)
  })

  test('a hidden pre-roll leaves no baseline or deferred effect', () => {
    const { time, data, mount, policy, surfaces } = rig()
    const { handle } = mount()
    handle.maybeRain()
    time.advance(64)
    policy.pageVisible = false
    time.advance(64)
    expect(time.pending).toBe(0)
    expect(data.size).toBe(0)
    policy.pageVisible = true
    time.advance(3000)
    expect(surfaces.made).toHaveLength(0)
    handle.maybeRain()
    time.advance(preroll - 1)
    expect(surfaces.made).toHaveLength(0)
    time.advance(1)
    expect(surfaces.made).toHaveLength(1)
  })

  test('pre-roll and cooldown survive reload, a replay passes only the cooldown', () => {
    const first = rig()
    first.mount().handle.maybeRain()
    first.time.advance(preroll)
    first.runtime.dispose()
    const { time, mount, policy, surfaces } = rig(false, first.data, 16, first.time.now())
    const { handle, bounds } = mount()
    expect(handle.maybeRain()).toBe(false)
    expect(handle.maybeRain(true)).toBe(true)
    expect(surfaces.made).toHaveLength(1)
    handle.stop()
    bounds.placeOn = false
    expect(handle.maybeRain(true)).toBe(false)
    bounds.placeOn = true
    policy.sharingScreen = true
    expect(handle.maybeRain(true)).toBe(false)
    policy.sharingScreen = false
    expect(mount('caught_up').handle.maybeRain()).toBe(true)
    time.advance(RAIN_COOLDOWN)
    expect(handle.maybeRain()).toBe(true)
  })

  test('recheck size, visibility, availability and an empty area after calibration', () => {
    for (const change of [
      { width: 319 },
      { height: 199 },
      { visible: 0.59 },
      { empty: false },
      { placeOn: false },
    ]) {
      const { time, mount, surfaces, data } = rig()
      const { handle, bounds } = mount()
      expect(handle.maybeRain()).toBe(true)
      Object.assign(bounds, change)
      time.advance(preroll)
      expect(time.pending).toBe(0)
      expect(data.has('fx_cooldown')).toBe(false)
      expect(surfaces.made).toHaveLength(0)
      expect(handle.maybeRain(true)).toBe(false)
    }
  })

  test('a display already at 30 Hz holds back whole UI motion and moving particles', () => {
    const { runtime, time, mount } = rig(false, new Map(), 34)
    const { handle } = mount()
    handle.maybeRain()
    time.advance(34 * PREROLL_FRAMES)
    expect(runtime.mode('moments')).toBe('still')
    expect(handle.enabled('eggs', true)).toBe(false)
    time.advance(3050)
    expect(time.pending).toBe(0)
    runtime.reset()
    expect(runtime.mode('seasons')).toBe('still')
  })

  test('untrusted and unavailable tab data never prevent a fresh pre-roll', () => {
    const data = new Map([
      ['fx_throttle', '{'],
      ['fx_cooldown', 'x'.repeat(2048)],
    ])
    const { time, mount, surfaces } = rig(false, data)
    expect(mount().handle.maybeRain()).toBe(true)
    expect(surfaces.made).toHaveLength(0)
    time.advance(preroll)
    expect(surfaces.made).toHaveLength(1)
  })

  test('Reset reuses the measured refresh, page hiding and sharing stop all work', () => {
    const data = new Map([['fx_throttle', '{"step":3,"displayMs":16}']])
    const { runtime, time, policy, mount, surfaces } = rig(false, data)
    const { handle } = mount()
    expect(runtime.paused).toBe(true)
    expect(handle.play(burst)).toBe(false)
    runtime.reset()
    expect(handle.play(burst)).toBe(true)
    expect(surfaces.made).toHaveLength(1)
    policy.pageVisible = false
    time.advance(16)
    expect(time.pending).toBe(0)
    policy.pageVisible = true
    handle.play(burst)
    policy.sharingScreen = true
    time.advance(16)
    expect(time.pending).toBe(0)
    expect(surfaces.made.every(c => c.width === 0)).toBe(true)
  })

  for (const compact of [false, true]) {
    const caps = compact ? COMPACT : DESKTOP
    test(`${caps.effects} surfaces share one frame and at most ${caps.live} particles`, () => {
      const { time, mount, surfaces } = rig(compact)
      const handles = Array.from({ length: caps.effects + 1 }, () => mount().handle)
      const result = handles.map(handle => handle.play(burst))
      expect(result.filter(Boolean)).toHaveLength(caps.effects)
      expect(time.pending).toBe(1)
      time.advance(preroll + 16)
      expect(time.pending).toBe(1)
      expect(surfaces.made).toHaveLength(caps.effects)
      const drawn = surfaces.made.flatMap(c =>
        c.ops.filter(([op]) => op === 'fillRect' || op === 'drawImage')
      )
      expect(drawn).toHaveLength(Math.min(caps.effects * caps.burst, caps.live))
      for (const handle of handles) handle.release()
      expect(time.pending).toBe(0)
      expect(handles[0].play(burst)).toBe(false)
    })
  }

  test('stale targets and denied canvas allocations take no slot, including before the first frame', () => {
    const { time, mount, runtime } = rig()
    let row: typeof box | null = box
    const list = mount('list').handle
    expect(list.maybeRain()).toBe(false)
    expect(list.play({ kind: 'messages', effect: 'balloons', target: () => row })).toBe(true)
    row = null
    time.advance(preroll)
    expect(time.pending).toBe(0)
    const failed = runtime.mount({
      area: 'home',
      bounds: () => box,
      placeOn: () => true,
      attach: () => {
        throw new Error('out of memory')
      },
    })
    expect(failed.play(burst)).toBe(false)
    expect(time.pending).toBe(0)
    expect(list.play(burst)).toBe(true)
    runtime.stopAll()
    expect(time.pending).toBe(0)
  })
})

test('a reaction targets the visible part of its chip', () => {
  expect(burstAt(box, { ...box, top: 190, height: 20, width: 24 })).toEqual({ x: 12, y: 5 })
  expect(burstAt(box, { ...box, top: 600 })).toBeNull()
  expect(burstAt(box, { ...box, left: -300 })).toBeNull()
  expect(
    program('list', box, { kind: 'reactions', emoji: 'plain text', target: () => box }, today)
  ).toBeNull()
  expect(program('preview', box, burst, today)).toBeNull()
  const request = { kind: 'messages', effect: 'season:halloween', target: () => box } as const
  expect(program('list', box, request, { ...today, excluded: new Set(['halloween']) })).toBeNull()
  expect(program('list', box, request, today)?.glyphs).toContain('🎃')
})

test('a rain an empty area asked for survives a settled state while it waits, and nothing else does', () => {
  const { runtime, time, mount, surfaces, policy } = rig()
  const area = mount('channel_empty')
  const other = mount('home')
  expect(area.handle.maybeRain()).toBe(true)
  expect(other.handle.maybeRain(true)).toBe(true)
  runtime.stopAll(true)
  time.advance(preroll + 40)
  expect(surfaces.made).toHaveLength(1)
  expect(other.bounds.removed).toBe(0)

  const next = rig()
  const queued = next.mount('channel_empty')
  expect(queued.handle.maybeRain()).toBe(true)
  next.runtime.stopAll()
  next.time.advance(preroll + 40)
  expect(next.surfaces.made).toHaveLength(0)

  const hidden = rig()
  const waiting = hidden.mount('channel_empty')
  expect(waiting.handle.maybeRain()).toBe(true)
  hidden.policy.pageVisible = false
  hidden.runtime.stopAll(true)
  hidden.time.advance(preroll + 40)
  expect(hidden.surfaces.made).toHaveLength(0)
  expect(policy.pageVisible).toBe(true)
})
