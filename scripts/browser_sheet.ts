import assert from 'node:assert/strict'
import type { Locator } from 'playwright-core'
import { HOLD_MS } from '../apps/web/app/lib/long_press'

// Pause on mount so even a slow test runner sees the first frame. Focusing a row
// below the viewport used to scroll the overlay and its backdrop up by a sheet
// height. At rest everything looked correct again.
export async function checkSheetEntry(
  sheet: Locator,
  open: () => Promise<void>,
  motion: 'slide' | 'instant' = 'slide'
) {
  const watch = await sheet.page().evaluateHandle(() => {
    const existing = new Set(document.querySelectorAll('[data-sheet]'))
    const observer = new MutationObserver(() => {
      const panel = [...document.querySelectorAll('[data-sheet]')].find(el => !existing.has(el))
      if (!panel) return
      observer.disconnect()
      for (const slide of panel.getAnimations()) slide.pause()
    })
    observer.observe(document.body, { childList: true, subtree: true })
    return observer
  })
  try {
    await open()
    await sheet.waitFor({ state: 'attached' })
  } finally {
    await watch.evaluate(observer => observer.disconnect())
    await watch.dispose()
  }
  const { animations, frames, height } = await sheet.evaluate(async el => {
    const overlay = el.parentElement!
    const backdrop = overlay.querySelector('[data-backdrop]')!
    const read = () => {
      const { top, bottom } = el.getBoundingClientRect()
      const scrim = backdrop.getBoundingClientRect()
      return {
        top,
        bottom,
        scroll: overlay.scrollTop,
        scrimTop: scrim.top,
        scrimBottom: scrim.bottom,
      }
    }
    const next = () => new Promise(resolve => requestAnimationFrame(resolve))
    const animations = el.getAnimations()
    const [slide] = animations
    const frames = [read()]
    if (slide) {
      const duration = Number(slide.effect!.getComputedTiming().duration)
      for (const part of [0.25, 0.5, 0.75]) {
        slide.currentTime = duration * part
        await next()
        frames.push(read())
      }
      slide.finish()
    }
    await next()
    frames.push(read())
    return { animations: animations.length, frames, height: innerHeight }
  })
  const detail = `${sheet} ${motion} entry: ${JSON.stringify(frames)}`
  assert.equal(animations, motion === 'slide' ? 1 : 0, detail)
  if (motion === 'slide') assert(Math.abs(frames[0].top - height) < 1, detail)
  for (const [i, frame] of frames.entries()) {
    assert.equal(frame.scroll, 0, detail)
    assert.equal(frame.scrimTop, 0, detail)
    assert.equal(frame.scrimBottom, height, detail)
    assert(frame.bottom >= height - 1, detail)
    if (i && motion === 'slide') assert(frame.top < frames[i - 1].top, detail)
    if (motion === 'instant') assert(Math.abs(frame.bottom - height) < 1, detail)
  }
  assert(Math.abs(frames.at(-1)!.bottom - height) < 1, detail)
}

// Aim at the actual hit target, including when the handle lies over a banner button.
export async function pullSheetDown(target: Locator, hold = false) {
  await target.scrollIntoViewIfNeeded()
  const { x, y, hit } = await target.evaluate(el => {
    const rect = el.getBoundingClientRect()
    const x = rect.left + rect.width / 2
    const y = rect.top + rect.height / 2
    return { x, y, hit: el.contains(document.elementFromPoint(x, y)) }
  })
  assert(hit, `Another element covers ${target}`)
  const page = target.page()
  const session =
    page.context().browser()?.browserType().name() === 'chromium'
      ? await page.context().newCDPSession(page)
      : null
  try {
    for (const dy of [0, 24, 64, 120]) {
      const type = dy === 0 ? 'touchStart' : 'touchMove'
      if (session)
        await session.send('Input.dispatchTouchEvent', { type, touchPoints: [{ x, y: y + dy }] })
      else
        await target.dispatchEvent(type.toLowerCase(), {
          touches: [{ identifier: 1, clientX: x, clientY: y + dy }],
        })
      if (hold && dy === 0) await page.waitForTimeout(HOLD_MS + 100)
    }
    if (session)
      await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    else await target.dispatchEvent('touchend')
  } finally {
    await session?.detach()
  }
}
