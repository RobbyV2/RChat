import type { Cancel, Time } from '../clock'
import { effectPlayers } from '../motion/effects'
import { jsonObject, jsonOr } from '../schema'
import type { StorageLike } from '../settings'
import { fxAllowed, type FxInput } from './gate'
import {
  CanvasPainter,
  fitSpec,
  releaseCanvas,
  sizeCanvas,
  SpriteAtlas,
  type CanvasFactory,
  type CanvasLike,
} from './painter'
import {
  COMPACT,
  DESKTOP,
  FxThrottle,
  FxWorld,
  PREROLL_FRAMES,
  RAIN_S,
  type EffectSpec,
} from './particles'
import type { FxKind } from './prefs'
import {
  EMPTY_AREAS,
  canRain,
  program,
  type Area,
  type Box,
  type FxPlay,
  type FxRequest,
  type Today,
} from './program'

export const RAIN_COOLDOWN = 20 * 60_000
const COOLDOWN = 'fx_cooldown'
const THROTTLE = 'fx_throttle'

export type FxSwitch = FxKind | 'manual'

export interface FxEnvironment {
  time: Time
  tab: StorageLike
  sprite: CanvasFactory
  screen(): { compact: boolean; dpr: number; ink: string }
  input(kind: FxSwitch): Omit<FxInput, 'paused' | 'placeOn' | 'wholeUi'>
  today(): Today
  changed(): void
}

export interface FxSurface {
  area: Area
  placeOn(): boolean
  // Read at the request and again when the pre-roll ends. No layout read per frame.
  bounds(): (Box & { visible: number; empty: boolean }) | null
  attach(): CanvasLike & { remove(): void }
}

export interface FxHandle {
  readonly area: Area
  enabled(kind: FxSwitch, wholeUi?: boolean): boolean
  play(request: FxPlay, started?: OnStart): boolean
  maybeRain(replay?: boolean): boolean
  stop(): void
  release(): void
}

// A companion animation belongs to the canvas that started it. It ends when that
// canvas stops, even on interruption before the nominal end of the animation.
type OnStart = (durationMs: number, party: typeof effectPlayers.party) => void | Cancel

interface Pending {
  request: FxRequest
  automatic: boolean
  started?: OnStart
}

interface Playing {
  kind: FxSwitch
  still: boolean
  opaque: boolean
  world: FxWorld
  painter: CanvasPainter
  canvas: ReturnType<FxSurface['attach']>
  reserved: number
  until: number
  first: boolean
  cancel?: Cancel
}

const saved = (store: StorageLike, key: string) => {
  const raw = store.getItem(key)
  return raw && raw.length < 1024 ? jsonOr(raw, jsonObject, null) : null
}

const isRain = (s: EffectSpec) => s.shape === 'rain' || s.shape === 'walk'
const seasonal = (r: FxRequest) => r.kind === 'seasons' && r.effect === 'today'
const wholeUi = (r: FxRequest) => r.kind === 'manual' && r.effect === 'party'

// One driver per tab. Each surface has a single slot, shared between pending and live
// playback. Reservations bound even particles a rain has yet to spawn.
export class FxRuntime {
  private readonly throttle: FxThrottle
  private readonly cooldown = new Map<Area, number>()
  private pending = new Map<FxSurface, Pending>()
  private playing = new Map<FxSurface, Playing>()
  private frame: Cancel | null = null
  private last: number | null = null
  private gaps: number[] = []
  private atlas: SpriteAtlas | null = null
  private motion: (() => void) | null = null
  private closed = false

  constructor(private readonly env: FxEnvironment) {
    this.throttle = new FxThrottle(DESKTOP, saved(env.tab, THROTTLE))
    const previous = saved(env.tab, COOLDOWN)
    const now = env.time.now()
    for (const area of EMPTY_AREAS) {
      const at = previous?.[area]
      if (typeof at === 'number' && now >= at && now - at < RAIN_COOLDOWN)
        this.cooldown.set(area, at)
    }
  }

  input(kind: FxSwitch, placeOn = true, wholeUi = false): FxInput {
    const values = this.env.input(kind)
    return {
      ...values,
      placeOn,
      wholeUi,
      lowPower: this.throttle.capped || values.lowPower,
      paused: this.closed || this.throttle.off,
    }
  }

  mode(kind: FxSwitch, placeOn = true, wholeUi = false) {
    return fxAllowed(this.input(kind, placeOn, wholeUi))
  }

  get paused() {
    return this.throttle.off
  }

  reset() {
    if (this.closed) return
    this.stopAll()
    this.throttle.reset()
    this.saveThrottle()
  }

  // A transform or cursor trail may be the first moving thing requested in this
  // tab. Share the empty frames with the canvas driver and reserve only one slot.
  whenMoving<K extends 'eggs' | 'moments' | 'trail'>(
    kind: K,
    start: (play: (typeof effectPlayers)[K]) => void
  ) {
    const allowed = () => this.mode(kind, true, true) === 'motion'
    if (this.motion || !allowed()) return false
    if (this.throttle.calibrated) start(effectPlayers[kind])
    else {
      this.motion = () => {
        if (allowed()) start(effectPlayers[kind])
      }
      this.schedule()
    }
    return true
  }

  mount(surface: FxSurface): FxHandle {
    let released = false
    const stop = () => {
      if (!this.pending.delete(surface) && !this.playing.has(surface)) return
      this.remove(surface)
      this.schedule()
    }
    return {
      area: surface.area,
      enabled: (kind, whole) => !released && this.mode(kind, surface.placeOn(), whole) !== 'off',
      play: (request, started) =>
        !released && this.accept(surface, { request, automatic: false, started }),
      maybeRain: (replay = false) => {
        if (released) return false
        return this.accept(surface, {
          request: { kind: 'seasons', effect: 'today' },
          automatic: !replay,
        })
      },
      stop,
      release() {
        if (released) return
        released = true
        stop()
      },
    }
  }

  // Keep an automatic rain through a settings refresh only if it is still allowed.
  // Hidden pages may not get another frame to cancel it until they are visible again.
  stopAll(keepQueued = false) {
    this.motion = null
    for (const [surface, item] of this.pending)
      if (
        !keepQueued ||
        !item.automatic ||
        this.mode(item.request.kind, surface.placeOn()) === 'off'
      )
        this.pending.delete(surface)
    for (const surface of this.playing.keys()) this.remove(surface)
    this.schedule()
    this.atlas?.clear()
    this.atlas = null
  }

  dispose() {
    this.closed = true
    this.stopAll()
  }

  private saveThrottle() {
    this.env.tab.setItem(THROTTLE, JSON.stringify(this.throttle))
    this.env.changed()
  }

  private remove(surface: FxSurface) {
    const playing = this.playing.get(surface)
    if (!playing) return
    this.playing.delete(surface)
    playing.cancel?.()
    playing.world.clear()
    releaseCanvas(playing.canvas)
    playing.canvas.remove()
  }

  private accept(surface: FxSurface, item: Pending) {
    if (this.closed || this.pending.has(surface) || this.playing.has(surface)) return false
    const ready = this.prepare(surface, item)
    if (!ready) return false
    if (this.throttle.calibrated) return this.start(surface, item, ready)
    this.pending.set(surface, item)
    this.schedule()
    return true
  }

  private prepare(surface: FxSurface, { request, automatic }: Pending) {
    const mode = this.mode(request.kind, surface.placeOn(), wholeUi(request))
    if (mode === 'off') return null
    const today = this.env.today()
    if (seasonal(request)) {
      const elapsed = this.env.time.now() - (this.cooldown.get(surface.area) ?? -Infinity)
      if (automatic && elapsed >= 0 && elapsed < RAIN_COOLDOWN) return null
      if (!today.active.some(a => a.season.rain)) return null
    }
    const screen = this.env.screen()
    const budget = screen.compact ? COMPACT : DESKTOP
    if (this.playing.size + this.pending.size >= budget.effects) return null
    const box = surface.bounds()
    if (!box || !(box.visible > 0 && box.width >= 1 && box.height >= 1)) return null
    if (seasonal(request) && (!box.empty || !canRain(surface.area, box, box.visible))) return null
    const plan = program(surface.area, box, request, today)
    if (!plan || (isRain(plan) && !this.throttle.rains)) return null
    const still = mode === 'still'
    const max = still ? 3 : screen.compact ? 4 : RAIN_S
    const spec = { ...plan, still, duration: Math.min(max, plan.duration ?? max) }
    return { box, spec, screen, budget }
  }

  private start(surface: FxSurface, item: Pending, ready = this.prepare(surface, item)) {
    if (!ready) return false
    const { box, spec, screen, budget } = ready
    const { compact, dpr } = screen
    const half = surface.area === 'caught_up'
    const caps = {
      ...budget,
      effects: 1,
      rain: half ? budget.rain / 2 : budget.rain,
      burst: half ? budget.burst / 2 : budget.burst,
    }
    let free = budget.live
    for (const { reserved } of this.playing.values()) free -= reserved
    const reserved = Math.min(
      free,
      isRain(spec) ? caps.rain : caps.burst,
      spec.still ? 12 : Infinity
    )
    if (reserved <= 0) return false

    const { width, height } = box
    let canvas: Playing['canvas'] | undefined
    try {
      const atlas = (this.atlas ??= new SpriteAtlas(this.env.sprite, compact ? 1.5 : 2, screen.ink))
      canvas = surface.attach()
      const scale = sizeCanvas(canvas, width, height, dpr, compact)
      const ctx = scale && canvas.getContext('2d')
      if (!ctx) return false
      const fitted = fitSpec(spec, atlas)
      atlas.prepare(fitted)
      const world = new FxWorld(
        width,
        height,
        { ...caps, live: reserved },
        Math.random,
        this.throttle
      )
      const id = world.start(fitted)
      if (id === null) return false
      const painter = new CanvasPainter(ctx, atlas, scale)
      painter.bind(id, fitted.glyphs, fitted.ink)
      this.playing.set(surface, {
        kind: item.request.kind,
        still: spec.still,
        opaque: false,
        world,
        painter,
        canvas,
        reserved,
        first: true,
        until: this.env.time.elapsed() + spec.duration * 1000,
      })
    } catch {
      // A device can refuse a canvas allocation. Text and input remain available.
      return false
    } finally {
      if (canvas && !this.playing.has(surface)) {
        releaseCanvas(canvas)
        canvas.remove()
      }
    }
    if (seasonal(item.request)) {
      this.cooldown.set(surface.area, this.env.time.now())
      this.env.tab.setItem(COOLDOWN, JSON.stringify(Object.fromEntries(this.cooldown)))
    }
    this.schedule()
    if (item.started && !spec.still) {
      const live = this.playing.get(surface)!
      const cancel = item.started(spec.duration * 1000, effectPlayers.party)
      if (cancel) {
        if (this.playing.get(surface) === live) live.cancel = cancel
        else cancel()
      }
    }
    return true
  }

  private schedule() {
    if (!this.motion && !this.pending.size && !this.playing.size) {
      this.frame?.()
      this.frame = null
      this.gaps = []
      this.last = null
      return
    }
    if (!this.frame) this.frame = this.env.time.frame(this.tick)
  }

  private tick = (at: number) => {
    this.frame = null
    const gap = this.last === null ? 0 : at - this.last
    this.last = at
    if (this.mode('manual') === 'off') {
      this.stopAll()
      return
    }
    if (!this.throttle.calibrated) {
      this.gaps.push(gap)
      if (this.gaps.length === PREROLL_FRAMES) {
        if (!this.throttle.calibrate(this.gaps)) {
          this.stopAll()
          return
        }
        this.saveThrottle()
        this.gaps = []
        const motion = this.motion
        this.motion = null
        motion?.()
        for (const [surface, item] of this.pending) {
          this.pending.delete(surface)
          this.start(surface, item)
        }
      }
      this.schedule()
      return
    }

    const start = this.env.time.elapsed()
    let starting = false
    for (const [surface, playing] of this.playing) {
      const mode = this.mode(playing.kind, surface.placeOn())
      if (mode === 'off' || (mode === 'still' && !playing.still) || at >= playing.until) {
        this.remove(surface)
        continue
      }
      const { world, painter, first } = playing
      starting ||= first
      playing.first = false
      try {
        world.step((first ? this.throttle.displayMs : gap) / 1000)
        if (world.idle) this.remove(surface)
        else {
          // A still scatter changes only during its fades. Keep checking for
          // interruptions, but leave its canvas alone while the picture is fixed.
          const opaque = playing.still && world.snapshot().every(p => p.alpha === 1)
          if (!opaque || !playing.opaque) world.paint(painter)
          playing.opaque = opaque
        }
      } catch {
        this.remove(surface)
      }
    }
    const step = this.throttle.step
    if (this.playing.size && this.throttle.observe(this.env.time.elapsed() - start, gap, starting))
      for (const { world } of this.playing.values()) world.stop()
    if (step !== this.throttle.step) this.saveThrottle()
    this.schedule()
  }
}
