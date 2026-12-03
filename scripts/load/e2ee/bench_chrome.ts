// The client's MLS steps in headless Chromium, at each size under <dir>. Run after
// `bun run build:wasm` and `cargo bench -p rchat-e2ee --bench mls -- fixtures <dir>`:
// bun scripts/load/e2ee/bench_chrome.ts <dir> [--json <file>]
import { existsSync, readdirSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'
import { findChrome, load } from '../lib'
import { table, type Result } from './steps'

const [dir, flag, jsonOut] = process.argv.slice(2)
if (!dir || (flag && (flag !== '--json' || !jsonOut))) {
  console.error('Usage: bun scripts/load/e2ee/bench_chrome.ts <dir> [--json <file>]')
  process.exit(2)
}
const browsers = process.env.PLAYWRIGHT_BROWSERS_PATH || join(homedir(), '.cache', 'ms-playwright')
const chrome = findChrome(browsers)
if (!chrome) {
  console.error(`No Chromium in ${browsers}`)
  process.exit(2)
}
const here = fileURLToPath(new URL('.', import.meta.url))
const wasmDir = join(here, '../../../apps/web/public/wasm')
const page = await Bun.build({ entrypoints: [join(here, 'page.ts')], target: 'browser' })
if (!page.success) throw new Error(page.logs.join('\n'))
const script = await page.outputs[0].text()

const inside = (base: string, rest: string) => {
  const path = normalize(join(base, rest))
  return path.startsWith(base) && existsSync(path) ? path : null
}
const server = Bun.serve({
  hostname: '127.0.0.1',
  port: 0,
  fetch(req) {
    const { pathname } = new URL(req.url)
    if (pathname === '/')
      return new Response('<!doctype html><script type="module" src="/page.js"></script>', {
        headers: { 'content-type': 'text/html' },
      })
    if (pathname === '/page.js')
      return new Response(script, { headers: { 'content-type': 'text/javascript' } })
    const file = pathname.startsWith('/wasm/')
      ? inside(wasmDir, pathname.slice(6))
      : pathname.startsWith('/fixtures/')
        ? inside(normalize(dir), pathname.slice(10))
        : null
    return file ? new Response(Bun.file(file)) : new Response('Not found', { status: 404 })
  },
})

const sizes = readdirSync(dir)
  .filter(d => /^\d+$/.test(d))
  .map(Number)
  .sort((a, b) => a - b)
const browser = await chromium.launch({ executablePath: chrome, headless: true })
try {
  const tab = await browser.newPage()
  tab.on('pageerror', e => console.error('pageerror:', String(e)))
  await tab.goto(`http://127.0.0.1:${server.port}/`)
  await tab.waitForFunction(() => 'bench' in window)
  const version = browser.version()
  const results: [number, Result][] = []
  const loads: Record<number, string[]> = {}
  for (const n of sizes) {
    const before = load()
    const result = await tab.evaluate(
      async n => (window as unknown as { bench: (n: number) => Promise<Result> }).bench(n),
      n
    )
    results.push([n, result])
    loads[n] = [before, load()]
    console.error(`${n} leaves done, ${load()}`)
  }
  console.log(`Chromium ${version}`)
  console.log(table(results))
  if (jsonOut)
    writeFileSync(
      jsonOut,
      JSON.stringify({
        runtime: `Chromium ${version}`,
        loads,
        results: Object.fromEntries(results),
      })
    )
} finally {
  await browser.close()
  server.stop(true)
}
