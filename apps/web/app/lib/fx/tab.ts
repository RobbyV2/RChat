import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import type { Cancel } from '../clock'
import { reducedMotionNow, watchReducedMotion } from '../motion/use_motion'
import type { Live } from '../place/live'
import type { Place } from '../place/place'
import type { DeviceStore } from '../platform/device_store'
import type { Power } from '../platform/power'
import { time } from '../platform/time'
import { webDeviceStore } from '../platform/web_device_store'
import { webPower } from '../platform/web_power'
import { sessionStore } from '../settings'
import { placeEffects, type FxPolicy } from './access'
import { openFxAccount, type FxAccount } from './account'
import { createArrivals } from './arrivals'
import { createClock } from './clock'
import { fxFeed } from './feed'
import { midnight } from './midnight'
import { fxKindOn, hemisphereFor, seasonsOff } from './prefs'
import { FxRuntime, type FxHandle, type FxSurface, type FxSwitch } from './runtime'
import type { Today } from './program'
import { createStyle } from './style'

export interface FxOwner {
  readonly account: AccountSession
  readonly policy: Live<FxPolicy>
  readonly createdAt?: number | null
}

export interface FxPlatform {
  power: Power
  device: DeviceStore
}

export interface FxHost {
  handle: FxHandle
  root: HTMLElement
  rain: boolean
  place: Place | null
}

const visible = () => document.visibilityState === 'visible'
const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone

// Constructed by the tab owner. No timers, canvas probes or browser listeners at import.
export function createFxTab(platform: FxPlatform = { power: webPower(), device: webDeviceStore }) {
  const clock = time()
  const compact = window.matchMedia('(pointer: coarse), (max-width: 599px)')
  const watchVisible = (cb: () => void) => {
    const change = () => {
      if (visible()) cb()
    }
    document.addEventListener('visibilitychange', change)
    return () => document.removeEventListener('visibilitychange', change)
  }
  const calendar = createClock({
    now: () => new Date(clock.now()),
    setTimer: (cb, ms) => clock.after(ms, cb),
    clearTimer: cancel => (cancel as Cancel)(),
    onVisible: watchVisible,
  })
  const listeners = new Set<() => void>()
  const interrupts = new Set<() => void>()
  const hosts = new Set<FxHost>()
  const stops: Cancel[] = []
  let owner: (FxOwner & { profile: FxAccount; off(): void }) | null = null
  let revision = 0
  let closed = false
  let cached: Today | null = null
  let greeting1999 = false
  const notify = () => {
    revision++
    for (const fn of listeners) fn()
  }
  const style = createStyle(document.documentElement.dataset, platform.device, clock, notify)
  const active = () =>
    owner && owner.profile.current() && client.shown() === owner.account ? owner : null
  const today = (): Today => {
    if (cached) return cached
    const current = active()
    const day = calendar.today()
    if (!current) return { day, hemisphere: 'north', active: [], excluded: new Set() }
    const prefs = current.profile.prefs()
    const hemisphere = hemisphereFor(prefs, zone())
    const excluded = seasonsOff(prefs, current.policy.get().allow)
    return (cached = { day, hemisphere, excluded, active: calendar.seasons(hemisphere, excluded) })
  }

  const runtime = new FxRuntime({
    time: clock,
    tab: sessionStore,
    sprite: () => document.createElement('canvas'),
    screen: () => ({
      compact: compact.matches,
      dpr: window.devicePixelRatio || 1,
      // Only a new sprite atlas needs a resolved style, never a pre-roll or rejected request.
      get ink() {
        return getComputedStyle(document.documentElement)
          .getPropertyValue('--color-on-surface')
          .trim()
      },
    }),
    input(kind) {
      const current = active()
      const prefs = current?.profile.prefs()
      const state = current?.account.store.getState()
      return {
        instanceOn: current?.policy.get().instanceOn === true,
        prefsOn: prefs?.on === true,
        kindOn: !!prefs && (kind === 'manual' || fxKindOn(prefs, kind)),
        reducedMotion: reducedMotionNow(),
        motion: state?.anim.motion ?? 'device',
        lowPower: platform.power.lowPower(),
        sharingScreen: client.calls.sharingScreen(),
        pageVisible: visible() && !!state && state.adminPage === null,
      }
    },
    today,
    changed: notify,
  })

  const arrivals = createArrivals(clock, place => {
    const current = active()
    if (!current || current.account !== place.account || runtime.mode('moments') === 'off')
      return null
    return placeEffects(place).get() ? current.profile : null
  })
  const offFeed = fxFeed.listen({
    message: event => void arrivals.message(event),
    reaction: event => void arrivals.reaction(event),
  })
  const countdown = midnight(clock, notify, () => {
    const current = host()
    if (!current?.handle.enabled('seasons')) return
    current.handle.stop()
    current.handle.play({ kind: 'seasons', effect: 'midnight' })
  })

  // `settled`: the account's state changed under the effects; nobody asked them to stop.
  const interrupt = (settled = false) => {
    arrivals.cancel()
    runtime.stopAll(settled)
    style.stop()
    for (const stop of [...interrupts]) stop()
  }
  const dayChanged = () => {
    cached = null
    const current = active()
    style.sync(
      current
        ? current.policy.get().instanceOn &&
            current.profile.prefs().on &&
            !today().excluded.has('april_fools')
        : null
    )
    countdown.sync(runtime.mode('seasons') !== 'off' && !today().excluded.has('new_year'))
    notify()
  }
  const refresh = () => {
    interrupt(true)
    dayChanged()
  }
  const detach = () => {
    const was = owner
    if (!was) return
    owner = null
    hosts.clear()
    greeting1999 = false
    arrivals.dispose()
    was.off()
    was.profile.dispose()
    refresh()
  }

  // Only visible viewports register. The last viewport the person used wins when
  // both a conversation and a thread are visible behind the palette.
  const show = (host: FxHost) => {
    const { root, handle } = host
    if (closed || !active() || handle.area === 'preview' || handle.area === 'dialog')
      return () => {}
    const select = () => {
      if (hosts.delete(host)) hosts.add(host)
    }
    hosts.add(host)
    root.addEventListener('focusin', select)
    root.addEventListener('pointerdown', select, true)
    return () => {
      root.removeEventListener('focusin', select)
      root.removeEventListener('pointerdown', select, true)
      hosts.delete(host)
    }
  }
  const host = () => {
    if (!active()) return null
    let selected: FxHost | null = null
    for (const entry of hosts) if (entry.root.isConnected) selected = entry
    return selected
  }
  const attach = (next: FxOwner) => {
    detach()
    const { account, policy } = next
    if (closed || account !== client.shown()) return () => {}
    const profile = openFxAccount(account, platform.device, refresh, notify)
    const unwatch = policy.subscribe(refresh)
    const offState = account.store.subscribe((s, before) => {
      if (!profile.current()) detach()
      else if (
        s.anim.motion !== before.anim.motion ||
        s.adminPage !== before.adminPage ||
        s.theme !== before.theme ||
        s.streamer !== before.streamer
      )
        refresh()
    })
    profile.session.addEventListener('abort', detach)
    owner = {
      account,
      profile,
      policy,
      createdAt: next.createdAt,
      off() {
        unwatch()
        offState()
        profile.session.removeEventListener('abort', detach)
      },
    }
    refresh()
    return () => {
      if (owner?.profile === profile) detach()
    }
  }

  // Check on emission as well as on receipt. Old references held by a menu or an
  // observer cannot act on a replacement session, including a return to the same account.
  const mount = (
    profile: FxAccount,
    place: Place | null,
    surface: Omit<FxSurface, 'placeOn'>
  ): FxHandle => {
    const local = place ? placeEffects(place) : null
    const placeOn = () =>
      active()?.profile === profile &&
      (!place || place.account === profile.account) &&
      (local?.get() ?? true)
    const handle = runtime.mount({ ...surface, placeOn })
    let enabled = placeOn()
    const off = local?.subscribe(() => {
      const next = placeOn()
      if (enabled === next) return
      enabled = next
      if (!enabled) interrupt()
      notify()
    })
    return {
      ...handle,
      release() {
        off?.()
        handle.release()
      },
    }
  }

  const onFocus = (e: FocusEvent) => {
    if (e.target instanceof Element && e.target.closest('[data-composer]')) interrupt()
  }
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') interrupt()
  }
  const page = refresh
  document.addEventListener('focusin', onFocus, true)
  document.addEventListener('keydown', onKey, true)
  document.addEventListener('visibilitychange', page)
  window.addEventListener('pagehide', refresh)
  const left = () => interrupt()
  window.addEventListener('blur', left)
  compact.addEventListener('change', refresh)
  stops.push(
    () => document.removeEventListener('focusin', onFocus, true),
    () => document.removeEventListener('keydown', onKey, true),
    () => document.removeEventListener('visibilitychange', page),
    () => window.removeEventListener('pagehide', refresh),
    () => window.removeEventListener('blur', left),
    () => compact.removeEventListener('change', refresh),
    calendar.onDayChange(dayChanged),
    watchReducedMotion(refresh),
    platform.power.subscribe(refresh),
    client.calls.watchSharing(refresh),
    client.subscribe(() => {
      if (owner && !active()) detach()
    })
  )
  const subscribe = (set: Set<() => void>) => (fn: () => void) => {
    set.add(fn)
    return () => {
      set.delete(fn)
    }
  }

  return {
    attach,
    mount,
    show,
    host,
    today,
    runtime,
    clock,
    arrivals,
    style,
    countdown: countdown.seconds,
    celebrate1999() {
      if (!active() || runtime.mode('eggs') === 'off') return
      greeting1999 = true
      notify()
    },
    partyGreeting: () => greeting1999 && runtime.mode('eggs') !== 'off',
    revision: () => revision,
    subscribe: subscribe(listeners),
    onInterrupt: subscribe(interrupts),
    interrupt,
    scope: active,
    enabled: (kind: FxSwitch, whole = false) => runtime.mode(kind, true, whole) !== 'off',
    dispose() {
      if (closed) return
      closed = true
      for (const stop of stops) stop()
      offFeed()
      calendar.stop()
      countdown.sync(false)
      detach()
      style.dispose()
      runtime.dispose()
      interrupts.clear()
      listeners.clear()
    },
  }
}

export type FxTab = ReturnType<typeof createFxTab>
