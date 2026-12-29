// Run with bun scripts/local_transcription_browser.ts --download (44 MB from Hugging Face)
// or set RCHAT_WHISPER_TINY to a directory containing the pinned files. Requires espeak-ng,
// Playwright (BROWSER=chromium by default) and the web app's public transcription assets.
// --shell exercises the packaged blob worker and an older WebView's abort APIs.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import { LOCAL_MODELS, localModel } from '../apps/web/app/lib/transcription/local_models'
import { browserFixture } from './browser_fixture'

const model = localModel(LOCAL_MODELS[0].id)
const prefix = `${model.id}/resolve/${model.revision}/`
const files = process.env.RCHAT_WHISPER_TINY
assert(files || process.argv.includes('--download'), 'Supply RCHAT_WHISPER_TINY or --download')
const name = process.env.BROWSER ?? 'chromium'
assert(name === 'chromium' || name === 'webkit' || name === 'firefox')
const speech = Bun.spawnSync([
  Bun.which('espeak-ng') || 'espeak',
  '--stdout',
  '-v',
  'en-us',
  '-s',
  '145',
  'Hello, world. This is a test of speech recognition.',
])
assert.equal(speech.exitCode, 0)
// A streaming WAV header omits the final lengths. Give browsers a finite file.
const wav = speech.stdout
wav.writeUInt32LE(wav.length - 8, 4)
wav.writeUInt32LE(wav.length - 44, 40)
const js = await browserFixture('local_transcription')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = join(base, 'app/globals.css')
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const shell = process.argv.includes('--shell')
const source = await Bun.file(
  new URL('../apps/web/public/transcription/worker.js', import.meta.url)
).text()
// Playwright cannot intercept a dedicated worker's requests in WebKit. Serve the
// seven pinned files from loopback in this fixture, preserving the request options.
const modelHost = 'https://huggingface.co/'
assert(source.includes(modelHost))
const requests: string[] = []
let allowed = false
const held = Promise.withResolvers<void>()
const code = (src: string) =>
  new Response(src, {
    headers: {
      'Content-Type': 'application/javascript',
      'Content-Security-Policy': "connect-src 'self'",
    },
  })
const runtime = ['/transcription/worker.js', '/transcription/ort.wasm']
const loaded: string[] = []
const unexpected: string[] = []
const server = Bun.serve({
  hostname: '127.0.0.1',
  port: 0,
  async fetch(req) {
    const { pathname: path, search } = new URL(req.url)
    if (req.method === 'GET' && !search) {
      if (path === '/')
        return new Response(
          `<!doctype html><html data-theme="black"><meta name="viewport" content="width=device-width"><style>${css}</style><body><script type="module" src="/_next/static/fixture.js"></script></body></html>`,
          {
            headers: {
              'Content-Type': 'text/html',
              'Content-Security-Policy':
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'; media-src 'self' blob:",
            },
          }
        )
      if (path === '/_next/static/fixture.js') return code(js)
      if (path === '/transcription/worker.js') {
        loaded.push(path)
        return code(source.replaceAll(modelHost, new URL('/models/', req.url).href))
      }
      const file = model.files.find(f => path === '/models/' + prefix + f.path)
      if (
        allowed &&
        file &&
        !req.headers.has('cookie') &&
        !req.headers.has('authorization') &&
        !req.headers.has('referer')
      ) {
        requests.push(file.path)
        if (file === model.files[1]) await held.promise
        return files
          ? new Response(Bun.file(join(files, file.path)))
          : fetch(modelHost + prefix + file.path)
      }
      if (path === '/sw-manifest.js')
        return code(
          'self.__RCHAT_SHELL_MANIFEST=["/"];self.__RCHAT_SHELL_FILES=["/_next/static/fixture.js"]'
        )
      if (path === '/sw.js' || runtime.includes(path)) {
        if (path !== '/sw.js') loaded.push(path)
        return new Response(
          Bun.file(new URL('../apps/web/public' + path, import.meta.url)),
          path.endsWith('.wasm')
            ? { headers: { 'Content-Type': 'application/octet-stream' } }
            : undefined
        )
      }
      if (path === '/favicon.ico') return new Response(null, { status: 204 })
    }
    unexpected.push(req.method + ' ' + path)
    return new Response(null, { status: 404 })
  },
})
const browser = await { chromium, firefox, webkit }[name].launch({
  executablePath: process.env.BROWSER_PATH ?? process.env[name.toUpperCase() + '_PATH'],
})
const page = await browser.newPage(
  shell ? { viewport: { width: 390, height: 700 }, hasTouch: true } : {}
)
try {
  const errors: Error[] = []
  const workers: string[] = []
  if (shell)
    await page.addInitScript(
      os => {
        Object.assign(window, {
          __RCHAT_DESKTOP__: { os, version: 'fixture' },
          __TAURI_INTERNALS__: {},
        })
        Object.defineProperty(AbortSignal, 'any', { value: undefined })
        Object.defineProperty(AbortSignal, 'timeout', { value: undefined })
      },
      name === 'webkit' ? 'ios' : name === 'chromium' ? 'android' : 'linux'
    )
  // Firefox doesn't always report a worker event for a service-worker response.
  // Count actual constructors, including those on the subsequent offline page.
  await page.exposeFunction('recordLocalWorker', (url: string) => workers.push(url))
  await page.addInitScript(() => {
    const observe = (window as unknown as { recordLocalWorker(url: string): void })
      .recordLocalWorker
    window.Worker = class extends Worker {
      constructor(url: URL | string, options?: WorkerOptions) {
        super(url, options)
        const path = new URL(url, location.href)
        observe(path.protocol === 'blob:' ? 'blob:' : path.pathname)
      }
    }
  })
  page.on('pageerror', e => errors.push(e))
  await page.context().route('**/*', async route => {
    const request = route.request()
    const url = request.url()
    if (new URL(url).origin === server.url.origin) return route.continue()
    unexpected.push(request.method() + ' ' + url)
    return route.abort()
  })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const clip = () =>
    page
      .locator('input[type=file]')
      .setInputFiles({ name: 'synthetic.wav', mimeType: 'audio/wav', buffer: wav })
  const automatic = page.getByRole('switch', { name: 'Start live captions automatically' })
  const cached = () =>
    page.evaluate(
      () =>
        new Promise<IDBValidKey[]>((resolve, reject) => {
          const request = indexedDB.open('rchat-whisper')
          request.onerror = () => reject(request.error)
          request.onsuccess = () => {
            const db = request.result
            const keys = db.transaction('files').objectStore('files').getAllKeys()
            db.close()
            keys.onerror = () => reject(keys.error)
            keys.onsuccess = () => resolve(keys.result)
          }
        })
    )
  const dialog = page.getByRole('dialog', { name: 'Audio transcript' })
  const transcript = dialog.getByRole('region', { name: 'Transcript' })
  const result = async () => {
    await transcript.or(button('Retry')).first().waitFor({ timeout: 120_000 })
    assert(await transcript.isVisible(), await dialog.innerText())
    const text = await transcript.innerText()
    assert.match(text, /hello|world|test|speech|recognition/i)
    await button('Close').click()
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await page.getByText(text, { exact: true }).count(), 0)
    return text
  }
  const checkDownload = async () => {
    await button('Transcribe').click()
    await dialog.getByText(/Hugging Face/).waitFor()
    await dialog.getByText(/Audio stays on this device/).waitFor()
    await button('Download and transcribe').waitFor()
  }
  await page.goto(server.url.href)
  await page.evaluate(async () => {
    await navigator.serviceWorker.register('/sw.js')
    await navigator.serviceWorker.ready
  })
  await page.waitForFunction(() => !!navigator.serviceWorker.controller)
  await clip()
  await checkDownload()
  await button('Cancel').click()
  assert.deepEqual([loaded, workers, requests, unexpected], [[], [], [], []])
  assert.deepEqual(await cached(), [])
  assert(await automatic.isDisabled())
  assert(!(await automatic.isChecked()))
  await checkDownload()
  allowed = true
  await button('Download and transcribe').click()
  const notification = page.locator('[data-model-download]')
  const bar = notification.getByRole('progressbar', { name: 'Downloading Whisper' })
  await dialog.waitFor({ state: 'detached' })
  await bar.waitFor({ state: 'attached' })
  await page.waitForFunction(
    () =>
      Number(
        document
          .querySelector('[data-model-download] [role=progressbar]')
          ?.getAttribute('aria-valuenow')
      ) > 0
  )
  const value = await bar.getAttribute('aria-valuenow')
  assert(Number(value) < 100 && (await notification.innerText()).includes(value + '%'))
  const geometry = await bar.evaluate(el => {
    const track = el.getBoundingClientRect()
    const fill = el.firstElementChild!.getBoundingClientRect()
    const card = el.closest('[data-model-download]')!.getBoundingClientRect()
    return {
      percent: Math.round((100 * fill.width) / track.width),
      inset: card.bottom - track.bottom,
      visible:
        track.width > 0 &&
        track.height > 0 &&
        card.left >= 0 &&
        card.right <= innerWidth &&
        card.bottom <= innerHeight,
    }
  })
  assert(
    geometry.visible && geometry.inset <= 2 && geometry.percent === Number(value),
    JSON.stringify(geometry)
  )
  await button('Transcribe').click()
  await page.locator('[data-model-download][data-highlighted]').waitFor()
  await notification.getByRole('button', { name: 'Dismiss' }).click()
  await notification.waitFor({ state: 'detached' })
  await button('Transcribe').click()
  await page.locator('[data-model-download][data-highlighted]').waitFor()
  assert.equal(await dialog.count(), 0)
  assert.equal(await notification.getByRole('button', { name: 'Cancel download' }).count(), 1)
  held.resolve()
  const text = await result()
  assert.equal(await notification.count(), 0)
  allowed = false
  assert.deepEqual(
    requests,
    model.files.map(f => f.path)
  )
  assert.deepEqual(loaded.slice().sort(), runtime.slice().sort())
  assert.deepEqual(workers, [shell ? 'blob:' : '/transcription/worker.js'])
  assert.deepEqual(await cached(), model.files.map(file => [model.id, file.sha256]).sort())
  assert(
    !(await page.evaluate(
      text => JSON.stringify([localStorage, sessionStorage]).includes(text),
      text
    ))
  )
  assert(await automatic.isEnabled())
  assert(!(await automatic.isChecked()))

  // Stop the only origin, so the app shell and the worker must both use the
  // real service worker's cache. Firefox's setOffline also disables navigation.
  if (name === 'chromium') await page.context().setOffline(true)
  await server.stop(true)
  await button('Transcribe').click()
  assert.equal(await result(), text)
  assert.equal(workers.length, 1)
  await page.reload()
  await clip()
  await button('Remove model').waitFor()
  await button('Transcribe').click()
  const local = button('Transcribe on this device')
  await local.waitFor()
  assert.equal(workers.length, 1)
  await button('Cancel').click()
  await button('Transcribe').click()
  await local.click()
  assert.equal(await result(), text)
  assert.equal(workers.length, 2)
  await automatic.click()
  assert(await automatic.isChecked())
  await button('Remove model').click()
  await button('Download model').waitFor()
  assert(await automatic.isDisabled())
  assert(!(await automatic.isChecked()))
  assert.deepEqual(await cached(), [])
  await checkDownload()
  await button('Cancel').click()
  assert.deepEqual(loaded.slice().sort(), runtime.slice().sort())
  assert.deepEqual(unexpected, [])
  assert.deepEqual(errors, [])
  console.log(name, 'PASS Whisper Tiny consent, download, transcription, offline reuse and removal')
} catch (error) {
  console.error({ loaded, unexpected, requests }, await page.locator('body').innerText())
  throw error
} finally {
  held.resolve()
  await browser.close()
  server.stop(true)
}
