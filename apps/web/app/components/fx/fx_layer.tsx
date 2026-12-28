'use client'

import {
  createContext,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react'
import type { Cancel } from '../../lib/clock'
import type { FxAccount } from '../../lib/fx/account'
import { yearsToday } from '../../lib/fx/moments'
import { bindTrail } from '../../lib/fx/trail'
import { canRain, emptyArea, type Area, type EmptyArea } from '../../lib/fx/program'
import type { FxHost, FxOwner, FxTab } from '../../lib/fx/tab'
import type { Place } from '../../lib/place/place'
import { isHosted } from '../../lib/place/place'
import { sameEmoji } from '../../lib/reactions'
import { Stack } from '../layout'

const Tab = createContext<FxTab | null>(null)
const Host = createContext<FxHost | null>(null)
const idle = () => () => {}
const zero = () => 0
const none = () => null
const no = () => false
const whoIn = (account: FxOwner['account']) => {
  const { me, guest } = account.store.getState()
  return me ? `user:${me.username}` : guest ? 'guest' : null
}

// Render the same children before the client owns the tab. Attachments from an old
// account are released before layout effects can create pictures for its replacement.
export function FxProvider({
  tab,
  account,
  policy,
  createdAt,
  children,
}: FxOwner & {
  tab: FxTab | null
  children: ReactNode
}) {
  const session = account.lifetime.sessionMark()
  // Settings belong to who is signed in: a restored session names its account after the first
  // render, and the binding follows it.
  const who = useSyncExternalStore(account.store.subscribe, () => whoIn(account), none)
  useLayoutEffect(
    () => tab?.attach({ account, policy, createdAt }),
    [tab, account, policy, createdAt, session, who]
  )
  return <Tab.Provider value={tab}>{children}</Tab.Provider>
}

export function useFx() {
  const tab = useContext(Tab)
  useSyncExternalStore(tab?.subscribe ?? idle, tab?.revision ?? zero, zero)
  const owner = tab?.scope()
  return owner && tab ? { tab, ...owner } : null
}

export const useFxHost = () => useContext(Host)

const EXCLUDED =
  '[data-composer-box],[data-composer],.stage,[data-call-head],[data-call-line],[data-share-picture]'
const clipped = (rect: DOMRect) => {
  const width = Math.min(innerWidth, rect.right) - Math.max(0, rect.left)
  const height = Math.min(innerHeight, rect.bottom) - Math.max(0, rect.top)
  return width <= 0 || height <= 0 ? 0 : (width * height) / (rect.width * rect.height)
}

interface Binding {
  tab: FxTab
  profile: FxAccount
  place: Place | null
  area: Area
  empty: boolean
  layer: HTMLElement
  ready(host: FxHost | null): void
}

// The layer is a sibling of the content. The surrounding viewport alone receives input.
export function bindFxLayer({ tab, profile, place, area, empty, layer, ready }: Binding) {
  const root = layer.parentElement
  if (!root || root.closest(EXCLUDED)) return
  let ratio = typeof IntersectionObserver === 'function' ? 0 : 1
  let previous = { width: 0, height: 0, rain: false, visible: false }
  let released = false
  const available = () => layer.isConnected && !root.querySelector(EXCLUDED)
  // Playback needs the current origin, including any scrolling since observation.
  const bounds = () => {
    if (released || !ratio || !available()) return null
    const rect = layer.getBoundingClientRect()
    return {
      left: rect.left,
      top: rect.top,
      width: rect.width,
      height: rect.height,
      visible: Math.min(ratio, clipped(rect)),
      empty,
    }
  }
  const handle = tab.mount(profile, place, {
    area,
    bounds,
    attach() {
      const canvas = document.createElement('canvas')
      canvas.setAttribute('aria-hidden', 'true')
      canvas.setAttribute('role', 'presentation')
      canvas.className = 'block size-full pointer-events-none'
      layer.appendChild(canvas)
      return canvas
    },
  })
  const stop = () => handle.stop()
  const input = ['wheel', 'touchmove', 'pointerdown', 'keydown', 'scroll']
  const listen = (on: boolean) => {
    for (const name of input) {
      if (on) root.addEventListener(name, stop, { capture: true, passive: true })
      else root.removeEventListener(name, stop, true)
    }
  }
  // An empty area found before the account's settings arrive rains once they allow it.
  let waiting: Cancel | undefined
  const rainNow = () => {
    if (released) return
    const play = previous.rain && !document.activeElement?.closest('[data-composer]')
    if (play && !handle.enabled('seasons')) {
      waiting ??= tab.subscribe(rainNow)
      return
    }
    waiting?.()
    waiting = undefined
    if (play) handle.maybeRain()
  }
  const measure = (size: DOMRectReadOnly, fraction: number) => {
    if (released) return
    const { width, height } = size
    const visible = fraction > 0 && width > 0 && height > 0 && available()
    const rain = visible && empty && canRain(area, size, fraction)
    if (
      previous.visible &&
      (!visible ||
        width !== previous.width ||
        height !== previous.height ||
        (previous.rain && !rain))
    )
      stop()
    if (visible !== previous.visible) listen(visible)
    const changed = previous.rain !== rain
    if (changed || previous.visible !== visible)
      ready(visible ? { handle, rain, root, place } : null)
    previous = { width, height, rain, visible }
    if (changed) rainNow()
  }
  // The observers already have layout results. In particular, the first resize can
  // arrive before we know if the layer is on screen at all.
  const intersection =
    typeof IntersectionObserver === 'function'
      ? new IntersectionObserver(
          entries => {
            const last = entries[entries.length - 1]
            if (!last) return
            ratio = last.isIntersecting ? last.intersectionRatio : 0
            measure(last.boundingClientRect, ratio)
          },
          { threshold: [0, 0.6, 1] }
        )
      : null
  // Only browsers missing an observer need direct measurements. A nested list
  // scrolling inside its viewport can't move the sibling effects layer.
  let frame: Cancel | undefined
  let resume: Cancel | undefined
  const mayMeasure = () => {
    if (released || !ratio) return false
    if (!tab.enabled('manual')) {
      resume ??= tab.subscribe(schedule)
      return false
    }
    resume?.()
    resume = undefined
    return true
  }
  const schedule = () => {
    if (frame || !mayMeasure()) return
    frame = tab.clock.frame(() => {
      frame = undefined
      if (!mayMeasure()) return
      const rect = layer.getBoundingClientRect()
      measure(rect, Math.min(ratio, clipped(rect)))
    })
  }
  const scroll = (event: Event) => {
    if (event.target === window || (event.target instanceof Node && event.target.contains(layer)))
      schedule()
  }
  const resize =
    typeof ResizeObserver === 'function'
      ? new ResizeObserver(entries => {
          const last = entries[entries.length - 1]
          if (!intersection) schedule()
          else if (last && ratio) measure(last.contentRect, ratio)
        })
      : null
  intersection?.observe(layer)
  resize?.observe(layer)
  if (!intersection) {
    window.addEventListener('scroll', scroll, true)
    schedule()
  }
  if (!intersection || !resize) window.addEventListener('resize', schedule)
  return () => {
    released = true
    waiting?.()
    resume?.()
    frame?.()
    intersection?.disconnect()
    resize?.disconnect()
    if (!intersection) window.removeEventListener('scroll', scroll, true)
    if (!intersection || !resize) window.removeEventListener('resize', schedule)
    if (previous.visible) listen(false)
    handle.release()
    if (previous.visible) ready(null)
  }
}

type Scope =
  | { area: EmptyArea; empty: boolean; place: Place | null }
  | { area: 'list'; place: Place; empty?: never; draftKey: string; atBottom(): boolean }
  | { area: 'dialog' | 'preview'; place?: never; empty?: never }

// Wrap an empty block, list viewport or a dedicated preview, never a complete pane.
// A list's scrolling child and the decorative layer occupy the same viewport.
export function FxLayer(props: Scope & { children: ReactNode }) {
  const { area, place, empty, children } = props
  // The owner is stable across streak updates, countdown ticks and style changes.
  // Those updates shouldn't render every viewport and friend request again.
  const tab = useContext(Tab)
  const owner = useSyncExternalStore(tab?.subscribe ?? idle, tab?.scope ?? none, none)
  const profile = owner?.profile
  const layer = useRef<HTMLElement>(null)
  const [host, ready] = useState<ReturnType<typeof useFxHost>>(null)
  const draftKey = props.area === 'list' ? props.draftKey : null
  const atBottom = props.area === 'list' ? props.atBottom : null
  const bottom = useRef(atBottom)
  useLayoutEffect(() => {
    bottom.current = atBottom
  }, [atBottom])
  useLayoutEffect(() => {
    if (!tab || !profile || !layer.current) return
    return bindFxLayer({
      area,
      place: place ?? null,
      empty: empty === true,
      tab,
      profile,
      layer: layer.current,
      ready,
    })
  }, [tab, profile, area, place, empty, draftKey])
  useLayoutEffect(() => {
    if (tab && host) return tab.show(host)
  }, [tab, host])
  const createdAt = area !== 'dialog' && area !== 'preview' && owner?.createdAt
  const trail = useSyncExternalStore(
    tab && createdAt && host ? tab.subscribe : idle,
    () =>
      !!(
        tab &&
        createdAt &&
        host &&
        yearsToday(createdAt, new Date(tab.clock.now())) &&
        profile?.member() &&
        host.handle.enabled('trail', true)
      ),
    no
  )
  useLayoutEffect(() => {
    if (trail && tab && host && layer.current) return bindTrail(tab, host, layer.current)
  }, [trail, tab, host])
  useLayoutEffect(() => {
    if (!tab || !place || !draftKey || !host || host.handle.area !== 'list') return
    return tab.arrivals.register({
      place,
      key: draftKey,
      handle: host.handle,
      atBottom: () => bottom.current?.() === true,
      rect: (id, emoji) => rowRect(host.root, isHosted(place), id, emoji),
    })
  }, [tab, host, place, draftKey])
  return (
    <Stack
      gap="none"
      data-fx-area={area}
      place={
        area !== 'home' && (emptyArea(area) || area === 'list')
          ? 'relative min-w-0 min-h-0 flex-1'
          : 'relative min-w-0'
      }
    >
      <Host.Provider value={host}>{children}</Host.Provider>
      <Stack
        gap="none"
        ref={layer}
        data-fx-layer=""
        aria-hidden="true"
        role="presentation"
        place="pointer-events-none absolute inset-0 z-raised overflow-hidden"
      />
    </Stack>
  )
}

// Never put a peer-supplied event id or reaction into a CSS selector. Rows can
// be virtualized, recycled or numbered anew while a frame is pending.
function rowRect(root: HTMLElement, hosted: boolean, id: string, emoji?: string) {
  if (!root.isConnected) return null
  const row = Array.from(root.querySelectorAll<HTMLElement>('[data-row]')).find(
    node =>
      (hosted ? node.dataset.mid : node.dataset.event) === id &&
      node.closest('[data-fx-area]') === root
  )
  if (!row) return null
  const node =
    emoji === undefined
      ? row
      : Array.from(row.querySelectorAll<HTMLElement>('[data-reaction]')).find(chip =>
          sameEmoji(chip.dataset.reaction ?? '', emoji)
        )
  if (!node) return null
  const box = node.getBoundingClientRect()
  const view = root.getBoundingClientRect()
  return clipped(box) > 0 &&
    box.left < view.right &&
    box.right > view.left &&
    box.top < view.bottom &&
    box.bottom > view.top
    ? box
    : null
}
