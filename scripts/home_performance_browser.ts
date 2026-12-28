// bun scripts/home_performance_browser.ts http://127.0.0.1:PORT/ > measurements.jsonl
// Use a disposable instance with open registration, PoW off and a burst limit above 150.
// CHROMIUM_PATH selects an installed headless shell. IDLE_MS defaults to 30 seconds on Home.
// PROFILE=1 adds CPU sampling for attribution. Keep those runs separate from latency runs.
// Times are in ms. "frame" uses two rAFs after input, "ready" waits for the destination too.
// "firstRows" and "hidden" describe the first frame. "rows" counts rows after settling.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { availableParallelism, loadavg } from 'node:os'
import { chromium, type CDPSession } from 'playwright-core'

const site = new URL(process.argv[2])
assert(
  site.origin === 'http://127.0.0.1:' + site.port && site.href === site.origin + '/',
  'Pass a disposable RChat URL on http://127.0.0.1:PORT/'
)
const idle = Number(process.env.IDLE_MS ?? 30000)
assert(Number.isSafeInteger(idle) && idle > 0)
const report = (data: unknown) => console.log(JSON.stringify(data))

async function post<T>(path: string, data: unknown, token?: string): Promise<T> {
  const res = await fetch(site.origin + '/api/v1' + path, {
    method: 'POST',
    redirect: 'error',
    headers: {
      'Content-Type': 'application/json',
      ...(token && { Authorization: 'Bearer ' + token }),
    },
    body: JSON.stringify(data),
  })
  assert(res.ok, path + ' HTTP ' + res.status)
  return res.json()
}

async function register() {
  const username = 'Perf' + randomUUID().slice(0, 8)
  const { token } = await post<{ token: string }>('/auth/register', {
    username,
    password: randomUUID(),
    avatar_kind: 'identicon',
  })
  return { username, token }
}

async function fixture() {
  const me = await register()
  const peer = await register()
  const { id } = await post<{ id: number }>('/dms', { username: peer.username }, me.token)
  const ids: number[] = []
  for (let i = 0; i < 150; i++) {
    const content =
      'Message ' +
      i +
      ' **Travel log** We went for a walk after breakfast.' +
      (i % 3 ? '' : ' We passed a small café. _It was very busy._')
    const message = await post<{ id: number }>(
      `/dms/${id}/messages`,
      { content },
      i % 2 ? me.token : peer.token
    )
    ids.push(message.id)
  }
  return {
    token: me.token,
    dm: `[data-dm="${id}"]`,
    row: (index: number) =>
      `[data-message-scroll]:not(.invisible) [data-row][data-mid="${ids[index]}"]`,
  }
}

declare global {
  interface Window {
    homeProbe: ReturnType<typeof observe>
  }
}

// Run in the page before its scripts. Start at the actual DOM event, excluding Playwright's
// actionability checks. Also time a frame after the destination exists, since a fast click can
// paint a placeholder followed by a much slower response handler.
function observe(home: string) {
  const tasks: PerformanceEntry[] = []
  const frames: PerformanceEntry[] = []
  const events: PerformanceEntry[] = []
  const watch = (type: string, entries: PerformanceEntry[]) =>
    new PerformanceObserver(list => entries.push(...list.getEntries())).observe({
      type,
      buffered: true,
      durationThreshold: 16,
    } as PerformanceObserverInit)
  watch('longtask', tasks)
  watch('long-animation-frame', frames)
  watch('event', events)
  const rows = () => document.querySelectorAll('[data-message-list] [data-row]').length
  let start = 0
  let target = home
  let frame: number | undefined
  let ready: number | undefined
  let firstRows: number | undefined
  let hidden: boolean | undefined
  const elapsed = () => Math.round(performance.now() - start)
  const check = () => {
    if (!document.querySelector(target)) return void requestAnimationFrame(check)
    requestAnimationFrame(() => {
      ready = elapsed()
    })
  }
  requestAnimationFrame(check)
  const input = (e: Event) => {
    if (!e.isTrusted || start !== -1) return
    start = e.timeStamp
    requestAnimationFrame(() => {
      firstRows = rows()
      hidden = !!document.querySelector('[data-message-scroll].invisible')
      requestAnimationFrame(() => {
        frame = elapsed()
      })
      check()
    })
  }
  for (const name of ['click', 'keydown', 'wheel'])
    addEventListener(name, input, { capture: true, passive: true })
  // A frame may already have started when a click is dispatched.
  const during = (e: PerformanceEntry) => e.startTime + e.duration > start
  const ms = (e: PerformanceEntry) => Math.round(e.duration)
  const probe = {
    arm(selector: string) {
      target = selector
      start = selector ? -1 : performance.now()
      frame = ready = firstRows = undefined
      hidden = undefined
    },
    done: () => ready !== undefined,
    read() {
      const event = events.find(e => during(e) && (e.name === 'click' || e.name === 'keydown'))
      const scripts = (
        performance.getEntriesByType('resource') as PerformanceResourceTiming[]
      ).filter(e => e.initiatorType === 'script')
      return {
        frame,
        ready,
        event: event?.duration,
        firstRows,
        hidden,
        rows: rows(),
        observed: elapsed(),
        ...(start === 0 && {
          fcp: performance.getEntriesByName('first-contentful-paint')[0]?.startTime,
          scripts: scripts.length,
          transferred: scripts.reduce((sum, e) => sum + e.transferSize, 0),
        }),
        long: tasks.filter(during).map(ms),
        frames: frames.filter(during).map(e => {
          type Script = { duration: number; forcedStyleAndLayoutDuration: number; invoker: string }
          const { scripts } = e as PerformanceEntry & { scripts: Script[] }
          return {
            ms: ms(e),
            forced: Math.round(scripts.reduce((sum, s) => sum + s.forcedStyleAndLayoutDuration, 0)),
            invoker: scripts
              .toSorted((a, b) => b.duration - a.duration)[0]
              ?.invoker.split('/')
              .pop(),
          }
        }),
      }
    },
  }
  window.homeProbe = probe
  return probe
}

async function stacks(cdp: CDPSession) {
  const { profile } = await cdp.send('Profiler.stop')
  const parents = new Map<number, number>()
  const names = new Map<number, string>()
  for (const { id, callFrame: f, children } of profile.nodes) {
    const file = f.url.split('/').pop()
    names.set(
      id,
      (f.functionName || 'anonymous') +
        (file ? `@${file}:${f.lineNumber + 1}:${f.columnNumber + 1}` : '')
    )
    for (const child of children ?? []) parents.set(child, id)
  }
  return profile.nodes
    .filter(n => n.hitCount && !['(idle)', '(program)'].includes(n.callFrame.functionName))
    .sort((a, b) => (b.hitCount ?? 0) - (a.hitCount ?? 0))
    .slice(0, 8)
    .map(node => {
      const stack = []
      for (let id: number | undefined = node.id; id && stack.length < 5; id = parents.get(id))
        stack.push(names.get(id))
      return { samples: node.hitCount, stack }
    })
}

// A failing local proxy for other origins keeps Chromium offline while preserving the HTTP
// cache. Playwright request routing would disable the cache for the warm reload.
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH,
  args: [
    '--proxy-server=http://127.0.0.1:1',
    '--proxy-bypass-list=<-loopback>;' + site.host,
    '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
  ],
})
try {
  const { token, dm, row } = await fixture()
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
    storageState: {
      cookies: [],
      origins: [{ origin: site.origin, localStorage: [{ name: 'rchat_token', value: token }] }],
    },
  })
  const errors: string[] = []
  page.on('pageerror', e => errors.push(e.name))
  const cdp = process.env.PROFILE === '1' ? await page.context().newCDPSession(page) : null
  await cdp?.send('Profiler.enable')
  report({
    date: new Date().toISOString(),
    chromium: browser.version(),
    cpus: availableParallelism(),
    load: loadavg(),
    profile: !!cdp,
    idle,
  })
  const home = 'main[data-home]:has([data-inbox-button]) [aria-label="Quick actions"]'
  await page.addInitScript(observe, home)
  const click = (selector: string) => () =>
    page
      .locator(selector + ':visible')
      .first()
      .click()
  const rail = (name: string) => click(`[data-rail="${name}"]`)
  const back = (label: string) => phase(label + ' → Home', home, rail('home'))
  async function phase(label: string, target: string | null, action: () => Promise<unknown>) {
    await cdp?.send('Profiler.start')
    if (target !== null) await page.evaluate(s => window.homeProbe.arm(s), target)
    await action()
    if (target !== '') {
      await page.waitForFunction(() => window.homeProbe.done())
      // Include the response after a cached first paint and any deferred layout.
      await page.waitForTimeout(600)
    }
    const result = await page.evaluate(() => window.homeProbe.read())
    report({ label, ...result, load: loadavg()[0], stacks: cdp ? await stacks(cdp) : undefined })
    assert.deepEqual(errors, [])
  }
  async function panels(pass: string) {
    await phase(pass + ' Inbox', '[data-inbox-tab=active]', click('[data-inbox-button]'))
    await phase(pass + ' Inbox → Home', '[data-inbox-button][aria-expanded=false]', () =>
      page.keyboard.press('Escape')
    )
    await phase(pass + ' Letters', '[data-letters-page]', rail('letters'))
    await back(pass + ' Letters')
    await phase(pass + ' Feed', 'section[aria-label="News feed"]', rail('feed'))
    await back(pass + ' Feed')
  }
  await phase('Cold startup', null, () => page.goto(site.href, { waitUntil: 'domcontentloaded' }))
  await phase('Warm reload', null, () => page.reload({ waitUntil: 'domcontentloaded' }))
  await panels('First')
  await phase('DM sidebar', dm, rail('dms'))
  await phase('Open DM', row(149), click(dm))
  for (const index of [99, 49]) {
    await page.locator('[data-message-scroll]').hover()
    await phase(`Page to ${199 - index} rows`, row(index), () => page.mouse.wheel(0, -20000))
  }
  const composer = page.locator('textarea[data-composer="hosted"]:visible').first()
  await composer.focus()
  await phase('Type in DM', 'textarea[data-composer="hosted"]', () => page.keyboard.press('x'))
  assert.equal(await composer.inputValue(), 'x')
  await phase('Clear draft', 'textarea[data-composer="hosted"]', () =>
    page.keyboard.press('Backspace')
  )
  assert.equal(await composer.inputValue(), '')
  await back('Full DM')
  await phase('Reopen full DM', row(149), rail('dms'))
  await back('Reopened DM')
  await panels('Warm')
  await phase('Warm DM', row(149), rail('dms'))
  await back('Warm DM')
  await phase('Idle on Home', '', () => page.waitForTimeout(idle))
  await phase('After idle DM', row(149), rail('dms'))
  await back('After idle DM')
  await panels('After idle')
} finally {
  await browser.close()
}
