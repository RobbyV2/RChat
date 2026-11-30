'use client'

import { createContext, useContext, useLayoutEffect, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import {
  drawerDrag,
  releaseDrawer,
  startDrawerDrag,
  startsInDrawerArea,
  type DrawerDrag,
  type DrawerSide,
} from '../lib/drawer_drag'
import { useSlotPlays } from '../lib/motion/use_motion'
import { mobileOs } from '../lib/platform/desktop'
import { time } from '../lib/platform/time'
import type { Cancel } from '../lib/clock'

// Closes the phone drawer a choice was made in; outside a drawer it does nothing.
export const DrawerClose = createContext<() => void>(() => {})

export const useDrawerClose = () => useContext(DrawerClose)

const overlaySelector = '[aria-modal="true"], [role="menu"], [role="listbox"], [data-popover]'

function takesOwnGesture(
  target: Element,
  root: HTMLElement,
  scrolled: WeakMap<Element, number>,
  at: number
) {
  if (
    target.closest(
      'input, textarea, select, [contenteditable="true"], [role="slider"], [role="separator"], audio, video'
    )
  )
    return true
  for (let el: Element | null = target; el && el !== root; el = el.parentElement) {
    const last = scrolled.get(el)
    if (last !== undefined && at - last < 120) return true
    if (
      el.scrollWidth > el.clientWidth + 1 &&
      /auto|scroll|overlay/.test(getComputedStyle(el).overflowX)
    )
      return true
  }
  return false
}

export function useDrawerSwipe(
  enabled: boolean,
  members: boolean,
  open: DrawerSide | null,
  onChange: (side: DrawerSide | null) => void
) {
  const root = useRef<HTMLDivElement>(null)
  const [preview, setPreview] = useState<DrawerSide | null>(null)
  const animateLeft = useSlotPlays('drawer')
  const animateRight = useSlotPlays('panel')
  useLayoutEffect(() => {
    const host = root.current
    if (!host || !enabled) return
    const ios =
      mobileOs() === 'ios' ||
      /iPhone|iPad|iPod/.test(navigator.userAgent) ||
      (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1)
    const available = { left: true, right: members }
    const scrolled = new WeakMap<Element, number>()
    let drag: DrawerDrag | null = null
    let panel: HTMLElement | null = null
    let scrim: HTMLElement | null = null
    let width = 0
    let settling: Cancel | null = null

    const blocked = () => {
      if (
        document.getSelection()?.isCollapsed === false ||
        document.documentElement.hasAttribute('data-dragging')
      )
        return true
      const own = host.querySelector('[data-drawer-panel]')
      return Array.from(document.querySelectorAll(overlaySelector)).some(
        el => el !== own && el.getClientRects().length > 0
      )
    }
    const paint = (side: DrawerSide, visible: number) => {
      if (!panel || !scrim || !width) return
      const shown = Math.min(width, Math.max(0, visible))
      panel.style.translate = `${(side === 'left' ? -1 : 1) * (width - shown)}px`
      scrim.style.opacity = String(shown / width)
    }
    const reset = () => {
      settling?.()
      settling = null
      drag = null
      if (panel) {
        panel.style.removeProperty('translate')
        panel.style.removeProperty('transition')
      }
      if (scrim) {
        scrim.style.removeProperty('opacity')
        scrim.style.removeProperty('transition')
      }
      panel = scrim = null
      host.removeEventListener('touchmove', move)
      setPreview(null)
    }
    const move = (e: TouchEvent) => {
      if (!drag) return
      if (
        e.touches.length !== 1 ||
        !e.cancelable ||
        e.defaultPrevented ||
        (!drag.side &&
          (blocked() || (e.target instanceof Element && e.target.closest('[data-lifted]'))))
      )
        return reset()
      const t = e.touches[0]
      drag = drawerDrag(drag, { x: t.clientX, y: t.clientY, time: e.timeStamp }, available)
      if (!drag) return reset()
      const side = drag.side
      if (!side) return
      e.preventDefault()
      if (!panel) {
        flushSync(() => setPreview(side))
        panel = host.querySelector('[data-drawer-panel]')
        scrim = host.querySelector('[data-drawer] [data-backdrop]')
        width = panel?.offsetWidth ?? 0
      }
      paint(side, open ? width - drag.distance : drag.distance)
    }
    const start = (e: TouchEvent) => {
      if (e.touches.length !== 1) return reset()
      if (
        settling ||
        !(e.target instanceof Element) ||
        e.target.closest('[data-phone-nav]') ||
        blocked() ||
        takesOwnGesture(e.target, host, scrolled, e.timeStamp)
      )
        return
      const rect = host.getBoundingClientRect()
      const style = getComputedStyle(host)
      const t = e.touches[0]
      if (
        !startsInDrawerArea(
          t.clientX - rect.left,
          rect.width,
          ios,
          parseFloat(style.paddingLeft),
          parseFloat(style.paddingRight)
        )
      )
        return
      drag = startDrawerDrag({ x: t.clientX, y: t.clientY, time: e.timeStamp }, open)
      host.addEventListener('touchmove', move, { passive: false })
    }
    const end = (e: TouchEvent) => {
      if (!drag) return
      const side = drag.side
      if (!side || !panel || !scrim || !width) return reset()
      const t = e.changedTouches[0]
      if (t && t.clientX !== drag.last.x) {
        const last = drawerDrag(drag, { x: t.clientX, y: t.clientY, time: e.timeStamp }, available)
        if (last?.side) drag = last
      }
      const dest = releaseDrawer(drag, width, ios, e.timeStamp)
      const finish = () => {
        if (dest !== open) onChange(dest)
        reset()
      }
      drag = null
      host.removeEventListener('touchmove', move)
      if (!(side === 'left' ? animateLeft : animateRight)) return finish()
      const timing = 'var(--motion-short) var(--motion-decelerate)'
      panel.style.transition = `translate ${timing}`
      scrim.style.transition = `opacity ${timing}`
      const duration = parseFloat(getComputedStyle(panel).transitionDuration) * 1000
      paint(side, dest ? width : 0)
      settling = time().after(duration, finish)
    }
    const scroll = (e: Event) => {
      if (e.target instanceof Element) scrolled.set(e.target, e.timeStamp)
    }
    host.addEventListener('scroll', scroll, true)
    host.addEventListener('touchstart', start, { passive: true })
    host.addEventListener('touchend', end, { passive: true })
    host.addEventListener('touchcancel', reset)
    return () => {
      host.removeEventListener('scroll', scroll, true)
      host.removeEventListener('touchstart', start)
      host.removeEventListener('touchend', end)
      host.removeEventListener('touchcancel', reset)
      reset()
    }
  }, [enabled, members, open, onChange, animateLeft, animateRight])
  return { root, preview }
}
