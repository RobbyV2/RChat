// bun scripts/chat_scroll_browser.ts. In-memory production message pane, no external requests.
// ROWS=480 FRAMES=240 BROWSER=chromium CPU_RATE=2 to simulate a longer list on a busy CPU.
// UNCAPPED=1 removes Chromium's frame limiter for a separate high-throughput comparison.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import tailwind from '@tailwindcss/postcss'
import postcss from 'postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import { browserFixture } from './browser_fixture'

const engine =
  process.env.BROWSER === 'webkit' ? webkit : process.env.BROWSER === 'firefox' ? firefox : chromium
const rows = Number(process.env.ROWS || 240)
const frames = Number(process.env.FRAMES || 180)
const cpu = Number(process.env.CPU_RATE || 1)
const uncapped = process.env.UNCAPPED === '1'
assert(Number.isSafeInteger(rows) && rows >= 100)
assert(Number.isSafeInteger(frames) && frames >= 60)
assert(cpu >= 1 && (cpu === 1 || engine === chromium))
assert(!uncapped || engine === chromium)

const js = await browserFixture('chat_scroll')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const browser = await engine.launch({
  executablePath: process.env[engine.name().toUpperCase() + '_PATH'],
  args: uncapped ? ['--disable-frame-rate-limit'] : [],
})
try {
  const page = await browser.newPage({ viewport: { width: 980, height: 800 } })
  const errors: string[] = []
  page.on('pageerror', e => {
    errors.push(e.message)
    console.error(e.message, e.stack?.slice(0, 400))
  })
  await page.route('**/*', route => {
    const { origin, pathname } = new URL(route.request().url())
    if (origin !== 'https://chat.test') return route.abort()
    if (pathname === '/bundle.js')
      return route.fulfill({ body: js, contentType: 'application/javascript' })
    if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(pathname))
      return route.fulfill({
        path: base + '/public' + pathname,
        contentType: pathname.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    if (pathname !== '/') return route.fulfill({ json: [] })
    return route.fulfill({
      body: `<!doctype html><html data-theme="dark"><style>${css}</style><body><script type="module" src="/bundle.js"></script>`,
      contentType: 'text/html',
    })
  })
  await page.goto('https://chat.test/?rows=' + rows)
  const list = page.locator('[data-message-scroll]')
  await list.locator('[data-mid="' + (rows + 20) + '"]').waitFor()
  const settle = () =>
    page.evaluate(
      () => new Promise<void>(r => requestAnimationFrame(() => requestAnimationFrame(() => r())))
    )
  await settle()
  assert.equal(await list.locator('[data-row]').count(), rows)
  await page.mouse.move(480, 340)
  // Start with a wheel event so the real follow/mark-read code sees user intent.
  await page.mouse.wheel(0, -420)
  await page.waitForFunction(() => {
    const el = document.querySelector('[data-message-scroll]')!
    return el.scrollHeight - el.scrollTop - el.clientHeight > 120
  })
  await settle()
  const cdp = engine === chromium ? await page.context().newCDPSession(page) : null
  await cdp?.send('Performance.enable')
  if (cpu !== 1) await cdp?.send('Emulation.setCPUThrottlingRate', { rate: cpu })
  const metrics = async () =>
    Object.fromEntries(
      (await cdp?.send('Performance.getMetrics'))?.metrics.map(m => [m.name, m.value]) ?? []
    )
  const measure = (frames: number) =>
    list.evaluate(async (el, frames) => {
      const times: number[] = []
      const work: number[] = []
      let start = 0
      // Capture before React handles the scroll and stop in the target phase.
      const begin = () => {
        start = performance.now()
      }
      const end = () => {
        work.push(performance.now() - start)
      }
      const step = () => new Promise<number>(resolve => requestAnimationFrame(resolve))
      const distance = el.scrollHeight - el.clientHeight
      el.scrollTop = distance * 0.9
      await step()
      await step()
      el.addEventListener('scroll', begin, { capture: true, passive: true })
      el.addEventListener('scroll', end, { passive: true })
      let prev = await step()
      // Sweep from 90% to 10% and back under a stationary mouse, one step per frame.
      for (let i = 1; i <= frames; i++) {
        el.scrollTop = distance * (0.1 + 0.8 * Math.abs(1 - (2 * i) / frames))
        const current = await step()
        times.push(current - prev)
        prev = current
      }
      el.removeEventListener('scroll', begin, true)
      el.removeEventListener('scroll', end)
      return { times, work, motion: document.documentElement.dataset.motion }
    }, frames)
  // Warm the same route before collecting measurements. Frame intervals include
  // the browser's paint and scheduling costs, unlike the event callbacks alone.
  await measure(30)
  const before = await metrics()
  const { times, work, motion } = await measure(frames)
  const after = await metrics()
  const round = (value: number) => Math.round(value * 1000) / 1000
  const stats = (data: number[]) => {
    const sorted = data.toSorted((a, b) => a - b)
    const at = (p: number) => round(sorted[Math.ceil(p * sorted.length) - 1])
    return {
      mean: round(data.reduce((a, b) => a + b, 0) / data.length),
      p50: at(0.5),
      p95: at(0.95),
      p99: at(0.99),
      max: at(1),
    }
  }
  console.log(
    JSON.stringify({
      engine: engine.name(),
      rows,
      frames,
      cpu,
      uncapped,
      motion,
      frameMs: stats(times),
      over25ms: times.filter(t => t > 25).length,
      events: work.length,
      scrollHandlerMs: stats(work),
      ...(cdp && {
        perFrameMs: Object.fromEntries(
          ['TaskDuration', 'ScriptDuration', 'LayoutDuration', 'RecalcStyleDuration'].map(k => [
            k,
            round(((after[k] - before[k]) * 1000) / frames),
          ])
        ),
      }),
    })
  )
  assert(work.length >= frames * 0.9, 'Scroll events did not follow the input')
  if (cpu !== 1) await cdp?.send('Emulation.setCPUThrottlingRate', { rate: 1 })
  // Test the app's own anchoring, independently of native browser compensation.
  await list.evaluate(el => {
    el.style.overflowAnchor = 'none'
    el.scrollTop = Math.round(el.scrollHeight / 2)
  })
  await settle()
  const anchor = () =>
    list.evaluate(el => {
      const top = el.getBoundingClientRect().top
      const first = [...el.querySelectorAll<HTMLElement>('[data-row]')].find(
        r => r.getBoundingClientRect().bottom > top
      )!
      return { id: first.dataset.mid, top: first.getBoundingClientRect().top - top }
    })
  const beforePage = await anchor()
  await page.evaluate(() => document.dispatchEvent(new Event('prepend-chat-page')))
  await list.locator('[data-mid="1"]').waitFor()
  await settle()
  const afterPage = await anchor()
  assert.equal(afterPage.id, beforePage.id)
  assert(Math.abs(afterPage.top - beforePage.top) < 1)
  await list.evaluate(el => {
    el.scrollTop = 120
  })
  await settle()
  const beforeResize = await anchor()
  assert(Number(beforeResize.id) < 21)
  await list.locator('[data-mid="1"]').evaluate(el => {
    el.style.paddingTop = '64px'
  })
  await settle()
  const afterResize = await anchor()
  assert.equal(afterResize.id, beforeResize.id)
  assert(Math.abs(afterResize.top - beforeResize.top) < 1)

  // The upper half of a hover toolbar sits outside its own row and must stay clickable.
  const row = list.locator('[data-mid="9"]')
  await row.evaluate(el => el.scrollIntoView({ block: 'center' }))
  await row.hover({ position: { x: 200, y: 12 } })
  const more = row.getByRole('button', { name: 'More', exact: true })
  await more.click({ trial: true, position: { x: 16, y: 7 } })
  await more.focus()
  assert(await more.evaluate(el => el.closest('[data-toolbar]')!.matches(':focus-within')))
  // Resizing a focused thread and changing text zoom must update the actions
  // without a new pointer entry or scroll.
  const bar = row.locator('[data-toolbar]')
  for (const [width, rem, quick, spare] of [
    [576, 16, true, true],
    [575, 16, false, true],
    [464, 16, false, true],
    [463, 16, false, false],
    [760, 20, true, true],
    [760, 24, false, true],
    [760, 32, false, false],
    [320, 8, false, false],
  ] as const) {
    await row.evaluate(
      (el, [width, rem]) => {
        el.style.width = width + 'px'
        document.documentElement.style.fontSize = rem + 'px'
      },
      [width, rem]
    )
    await settle()
    assert.equal(await bar.locator('button[data-quick]').first().isVisible(), quick)
    assert.equal(await bar.locator('button[data-spare]').first().isVisible(), spare)
    for (const name of ['Reply', 'Add reaction', 'More'])
      assert(await bar.getByRole('button', { name, exact: true }).isVisible())
    assert(await more.evaluate(el => el === document.activeElement))
  }
  await row.evaluate(el => {
    el.style.removeProperty('width')
    document.documentElement.style.removeProperty('font-size')
  })
  await settle()
  // At the very top of a short grouped message, the toolbar moves down into
  // the next row. The next message must not intercept clicks on the lower edge.
  const short = list.locator('[data-mid="7"]')
  await short.evaluate(el => {
    const list = el.closest('[data-message-scroll]')!
    list.scrollTop += el.getBoundingClientRect().top - list.getBoundingClientRect().top
  })
  await settle()
  const bounds = await short.boundingBox()
  assert(bounds)
  await page.mouse.move(200, bounds.y + 10)
  await settle()
  assert(
    await short.getByRole('button', { name: 'More', exact: true }).evaluate(el => {
      const box = el.getBoundingClientRect()
      return el.contains(document.elementFromPoint(box.left + box.width / 2, box.bottom - 4))
    })
  )
  assert.deepEqual(errors, [])
} finally {
  await browser.close()
}
