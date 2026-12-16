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
  if (!root || root.closest(EXCLUDED) || root.querySelector(EXCLUDED)) return
  let ratio = typeof IntersectionObserver === 'function' ? 0 : 1
  let previous: { width: number; height: number; rain: boolean; visible: boolean } | null = null
  let released = false
  const bounds = () => {
    if (released || !layer.isConnected || root.querySelector(EXCLUDED)) return null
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
  // An empty area found before the account's settings arrive rains once they allow it.
  let owed = false
  const rainNow = () => {
    owed = false
    if (released || !previous?.rain || document.activeElement?.closest('[data-composer]')) return
    if (handle.enabled('seasons')) handle.maybeRain()
    else owed = true
  }
  const offTab = tab.subscribe(() => {
    if (owed) rainNow()
  })
  const measure = () => {
    if (released) return
    const box = bounds()
    const visible = !!box && box.visible > 0
    const rain = !!box && empty && canRain(area, box, box.visible)
    if (
      !box ||
      !visible ||
      (previous &&
        (box.width !== previous.width ||
          box.height !== previous.height ||
          (previous.rain && !rain)))
    )
      stop()
    if (!previous || previous.rain !== rain || previous.visible !== visible)
      ready(visible ? { handle, rain, root, place } : null)
    const began = rain && !previous?.rain
    previous = { width: box?.width ?? 0, height: box?.height ?? 0, rain, visible }
    if (began) rainNow()
    else if (!rain) owed = false
  }
  const intersection =
    typeof IntersectionObserver === 'function'
      ? new IntersectionObserver(
          entries => {
            const last = entries[entries.length - 1]
            if (!last) return
            ratio = last.isIntersecting ? last.intersectionRatio : 0
            measure()
          },
          { threshold: [0, 0.6, 1] }
        )
      : null
  const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null
  intersection?.observe(layer)
  resize?.observe(layer)
  if (!intersection) window.addEventListener('scroll', measure, true)
  if (!resize) window.addEventListener('resize', measure)
  const input = ['wheel', 'touchmove', 'pointerdown', 'keydown', 'scroll']
  for (const name of input) root.addEventListener(name, stop, { capture: true, passive: true })
  measure()
  return () => {
    released = true
    offTab()
    intersection?.disconnect()
    resize?.disconnect()
    if (!intersection) window.removeEventListener('scroll', measure, true)
    if (!resize) window.removeEventListener('resize', measure)
    for (const name of input) root.removeEventListener(name, stop, true)
    handle.release()
    ready(null)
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
  const fx = useFx()
  const tab = fx?.tab
  const profile = fx?.profile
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
  const trail = !!(
    fx?.createdAt &&
    profile?.member() &&
    area !== 'dialog' &&
    area !== 'preview' &&
    host?.handle.enabled('trail', true) &&
    yearsToday(fx.createdAt, new Date(fx.tab.clock.now()))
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
