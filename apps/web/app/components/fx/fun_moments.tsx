'use client'

import { useEffect, useRef, type RefObject } from 'react'
import { streakKey } from '../../lib/fx/arrivals'
import { greeting, streakLabel, yearsToday } from '../../lib/fx/moments'
import type { FxHost } from '../../lib/fx/tab'
import type { HostedDm, P2pDm, Place } from '../../lib/place/place'
import { Pill } from '../controls'
import { useFx, useFxHost } from './fx_layer'

// Put the timer in the header, outside title/status live regions.
export function NewYearTimer() {
  const fx = useFx()
  const seconds = fx?.tab.countdown()
  if (
    !fx ||
    !seconds ||
    !fx.tab.enabled('seasons') ||
    fx.tab.host()?.handle.enabled('seasons') === false
  )
    return null
  return (
    <Pill role="timer" aria-live="off">
      New Year in {seconds}
    </Pill>
  )
}

export function DmStreak({ place }: { place: HostedDm | P2pDm }) {
  const fx = useFx()
  if (
    !fx?.tab.enabled('moments') ||
    fx.account !== place.account ||
    (place.kind === 'p2pDm' && !place.app.isCurrent())
  )
    return null
  const days = fx.profile.streak(streakKey(place), fx.tab.today().day)
  return days ? (
    <span
      role="img"
      title={streakLabel(days)}
      aria-label={streakLabel(days)}
      className="shrink-0 text-xs tabular-nums"
    >
      ✨ {days}
    </span>
  ) : null
}

// A personal celebration takes the slot ahead of an automatic rain. A second
// render, navigating back, or another header must leave that slot alone.
function useDaily(name: string | null, effect: 'balloons' | 'confetti') {
  const fx = useFx()
  const host = useFxHost()
  const profile = fx?.profile
  const day = fx?.tab.today().day
  useEffect(() => {
    if (!profile || day === undefined || !name || !host?.handle.enabled('moments')) return
    profile.once(name, day, () => {
      host.handle.stop()
      return host.handle.play({ kind: 'moments', effect })
    })
  }, [profile, day, name, host, effect])
}

export function HomeGreeting() {
  const fx = useFx()
  const host = useFxHost()
  const here = host?.handle.area === 'home'
  const party = here && fx?.tab.partyGreeting()
  const occasion =
    here && fx?.profile.member() && !party
      ? greeting({
          now: new Date(fx.tab.clock.now()),
          createdAt: fx.createdAt ?? null,
          birthday: fx.profile.prefs().birthday,
          streamer: fx.account.store.getState().streamer,
          momentsOn: host.handle.enabled('moments'),
        })
      : null
  useDaily(occasion ? 'home' : null, 'balloons')
  const line = party ? "Party like it's 1999" : occasion?.line
  return line ? <p className="text-base font-medium">{line}</p> : null
}

// A cake by a server's name on the yearly day it was made, and one burst over the list on screen
// the first time that day.
export function ServerBirthday({ createdAt }: { createdAt: number }) {
  const fx = useFx()
  const tab = fx?.tab
  const profile = fx?.profile
  const day = tab?.today().day
  const years = tab && tab.enabled('moments') ? yearsToday(createdAt, new Date(tab.clock.now())) : 0
  useEffect(() => {
    if (!tab || !profile || !years || day === undefined) return
    profile.once(`server:${createdAt}`, day, () => {
      const host = tab.host()
      return !!host && host.handle.play({ kind: 'moments', effect: 'confetti' })
    })
  }, [tab, profile, years, day, createdAt])
  return years ? (
    <span role="img" aria-label="Server birthday" title="Server birthday">
      🎂
    </span>
  ) : null
}

// The host and row are local view objects. A friendship transition should call
// this once at its source, never while rendering a restored friends list.
export function friendAdded(host: FxHost, row: HTMLElement) {
  return host.handle.play({
    kind: 'moments',
    effect: 'hearts',
    target: () => (row.isConnected && host.root.contains(row) ? row.getBoundingClientRect() : null),
  })
}

export function onboardingDone(host: FxHost) {
  return host.handle.area === 'dialog' && host.handle.play({ kind: 'moments', effect: 'confetti' })
}

// The composer supplies its own existing Send ref. Only the icon spins, preserving
// the button box, focus outline, title, menu anchor and click target.
export function useSendMilestone(
  place: Place,
  key: string | null,
  button: RefObject<HTMLButtonElement | null>
) {
  const fx = useFx()
  const tab = fx?.tab
  const profile = fx?.profile
  useEffect(() => {
    if (!tab || !profile || !key || profile.account !== place.account) return
    let live = true
    const animations: Animation[] = []
    const stop = () => {
      for (const animation of animations.splice(0)) animation.cancel()
    }
    const off = tab.onInterrupt(stop)
    const remove = tab.arrivals.sender({ place, key }, () => {
      const element = button.current
      const icon = element?.querySelector('svg')
      if (!element || !icon || !element.animate || !icon.animate) return
      tab.runtime.whenMoving('moments', sent => {
        if (!live || button.current !== element || !element.isConnected || !profile.current())
          return
        stop()
        animations.push(...sent(element, icon))
      })
    })
    return () => {
      live = false
      remove()
      off()
      stop()
    }
  }, [tab, profile, place, key, button])
}

// Mounted beside a composer's Send button, which it never wraps.
export function SendMilestone({
  place,
  draftKey,
  button,
}: {
  place: Place
  draftKey: string | null
  button: RefObject<HTMLButtonElement | null>
}) {
  useSendMilestone(place, draftKey, button)
  return null
}

// A confetti burst over the layer around it, once, when it is mounted where a step was finished.
export function Celebrate() {
  const host = useFxHost()
  const done = useRef(false)
  useEffect(() => {
    if (!host || done.current) return
    done.current = true
    onboardingDone(host)
  }, [host])
  return null
}
