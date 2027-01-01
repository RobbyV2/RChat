// bun scripts/live_captions_browser.ts. Synthetic remote audio, no devices or network.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import postcss from 'postcss'
import { browserFixture } from './browser_fixture'

const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const js = await browserFixture('live_captions')
const name = process.env.BROWSER ?? 'chromium'
assert(name === 'chromium' || name === 'webkit' || name === 'firefox')
const browser = await { chromium, webkit, firefox }[name].launch({
  executablePath: process.env.BROWSER_PATH ?? process.env[name.toUpperCase() + '_PATH'],
})
const page = await browser.newPage({ serviceWorkers: 'block' })
const errors: Error[] = []
const unexpected: string[] = []
let worklets = 0
// AudioWorklets can fetch their modules outside Playwright's route handler.
const server = Bun.serve({
  hostname: '127.0.0.1',
  port: 0,
  fetch(request) {
    const { pathname: path, search } = new URL(request.url)
    if (request.method === 'GET' && !search) {
      if (path === '/')
        return new Response(
          `<!doctype html><html data-theme="dark"><style>${css}</style><body><script type="module" src="/bundle.js"></script>`,
          {
            headers: {
              'Content-Type': 'text/html',
              'Content-Security-Policy': "connect-src 'self'",
            },
          }
        )
      if (path === '/bundle.js')
        return new Response(js, { headers: { 'Content-Type': 'application/javascript' } })
      if (path === '/worklets/live_captions.js') {
        worklets++
        return new Response(Bun.file(base + '/public' + path))
      }
      if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(path))
        return new Response(Bun.file(base + '/public' + path))
      if (path === '/api/channels/1/room')
        return Response.json({
          channel_id: 1,
          server: 'hall',
          live: true,
          can_manage: false,
          can_announce: false,
          speakers: ['blair'],
          topic: null,
          event_id: null,
          invited_by: null,
          invited: [],
          hands: [],
          muted: [],
          spotlight: [],
        })
      if (path === '/favicon.ico') return new Response(null, { status: 204 })
    }
    unexpected.push(request.method + ' ' + path)
    return new Response(null, { status: 404 })
  },
})
try {
  page.setDefaultTimeout(15_000)
  page.setDefaultNavigationTimeout(30_000)
  page.on('pageerror', error => errors.push(error))
  await page.route('**/*', route => {
    const request = route.request()
    const url = request.url()
    if (request.resourceType() === 'font') return route.abort()
    if (new URL(url).origin === server.url.origin) return route.continue()
    unexpected.push(url)
    return route.abort()
  })
  await page.goto(server.url.href)
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const prompt = page.getByRole('dialog', { name: 'Live captions' })
  const line = page.getByRole('status', { name: 'Live captions' })
  const on = button('Turn on live captions')
  const off = button('Turn off live captions')
  const state = () => page.evaluate(() => window.liveCaptions.state())
  const endpoint = 'https://captions.test/transcribe'
  const language = page.getByRole('combobox', { name: 'Spoken language' })
  let phrases = 0
  const tone = (seconds = 0.45) => page.evaluate(n => window.liveCaptions.tone(n), seconds)
  const silent = async () => {
    // Advance through a full phrase and the worklet's trailing silence.
    await page.waitForFunction(end => window.liveCaptions.state().time > end + 0.9, await tone())
    assert.equal((await state()).aborted.length, phrases)
  }
  const connected = async (count: number) => {
    await page.waitForFunction(n => window.liveCaptions.state().captures.length >= n, count)
    const { captures } = await state()
    assert.equal(captures.length, count)
    assert.equal(captures.at(-1), 'running')
  }
  const consent = async () => {
    await prompt.getByText(endpoint).waitFor()
    await prompt.getByText('fixture-only').waitFor()
    await prompt.getByText(/encrypted/).waitFor()
    await button('Send audio for this call').click()
    await prompt.waitFor({ state: 'detached' })
    await line.getByText('External captions on').waitFor()
    await line.getByRole('img', { name: 'Using an external transcription service' }).waitFor()
    assert.equal(await off.count(), 2)
    assert.equal(await line.count(), 1)
  }
  const phrase = async (continuous = false) => {
    const i = phrases++
    await tone(continuous ? 5 : 0.45)
    await page.waitForFunction(i => window.liveCaptions.state().aborted.length > i, i)
    assert.equal((await state()).aborted[i], false)
    const upload = await page.evaluate(i => window.liveCaptions.upload(i), i)
    assert.equal(upload.model, 'fixture-only')
    assert.equal(upload.language, await language.inputValue())
    assert.equal(upload.name, 'audio.wav')
    const wav = Buffer.from(upload.bytes)
    assert.equal(wav.toString('ascii', 0, 4), 'RIFF')
    assert.equal(wav.readUInt16LE(22), 1)
    assert.equal(wav.readUInt32LE(24), 16_000)
    assert.equal(wav.readUInt16LE(34), 16)
    const duration = (wav.length - 44) / 32_000
    assert(duration > 0.45 && duration <= 4)
    if (continuous) assert.equal(duration, 4)
    // Skip tiny resampling artifacts near zero. A median over ten-cycle
    // windows excludes lead-in, trailing silence and isolated audio dropouts.
    const crossings: number[] = []
    let negative = false
    for (let at = 44; at < wav.length; at += 2) {
      const value = wav.readInt16LE(at)
      if (value < -1000) negative = true
      if (negative && value > 1000) {
        crossings.push(at / 2)
        negative = false
      }
    }
    assert(crossings.length > (continuous ? 1500 : 120))
    const widths = crossings
      .slice(10)
      .map((at, i) => at - crossings[i])
      .sort((a, b) => a - b)
    const hz = Math.round((10 * 16_000) / widths[Math.floor(widths.length / 2)])
    assert(Math.abs(hz - 440) < 25, `Unexpected tone: ${hz} Hz`)
    console.log(name, 'phrase', i + 1, duration, 'seconds,', hz, 'Hz')
    return i
  }
  const reply = (i: number, text: string) =>
    page.evaluate(({ i, text }) => window.liveCaptions.reply(i, text), { i, text })
  const late = async (i: number) => {
    assert.equal((await state()).aborted[i], true)
    await reply(i, 'Stale result')
    await silent()
    assert.equal(await page.getByText('Stale result').count(), 0)
  }

  await button('Join voice').click()
  await on.first().waitFor()
  assert.equal(await on.count(), 2)
  const playback = (active: boolean) =>
    page.waitForFunction(active => {
      const audio = document.querySelector<HTMLAudioElement>('[data-remote-audio]')
      if (!audio) return false
      return active
        ? !!audio.srcObject && !audio.paused && !audio.muted && audio.readyState >= 3
        : audio.srcObject === null && audio.paused
    }, active)
  await playback(true)
  const automatic = page.getByRole('switch', { name: 'Start live captions automatically' })
  assert(await automatic.isDisabled())
  await on.first().click()
  await prompt.getByText(/Audio stays on this device/).waitFor()
  await button('Download and start captions').waitFor()
  await button('Cancel').click()

  // The endpoint is configured entirely through the app's settings.
  await page.getByRole('radio', { name: 'Compatible API' }).click()
  assert.equal(await automatic.count(), 0)
  await on.last().click()
  await line.getByText(/Set a transcription endpoint/).waitFor()
  await button('Dismiss caption error').click()
  const address = page.getByRole('textbox', { name: 'Transcription endpoint' })
  await address.fill('http://captions.test/transcribe')
  assert(await button('Save endpoint').isDisabled())
  await address.fill(endpoint)
  await page.getByRole('textbox', { name: 'API model name' }).fill('fixture-only')
  await button('Save endpoint').click()
  await page.getByText('Endpoint updated.').waitFor()
  await language.selectOption('es')
  await on.first().click()
  await prompt.getByText(endpoint).waitFor()
  await silent()
  await button('Cancel').click()
  await on.last().click()
  await prompt.getByText(endpoint).waitFor()
  assert.equal(worklets, 0)
  assert.deepEqual((await state()).captures, [])

  await consent()
  await connected(1)
  const transcript = 'Hello from the stage'
  await reply(await phrase(), transcript)
  await line.getByText(transcript).waitFor()
  assert.match(await line.innerText(), /blair/i)
  const paused = await phrase()
  await button('Deafen (others see you as muted)').first().click()
  await line.getByText('Captions paused while deafened').waitFor()
  await playback(false)
  assert.equal(await page.getByText(transcript).count(), 0)
  await late(paused)
  assert.deepEqual((await state()).captures, ['closed'])
  await button('Undeafen').last().click()
  await playback(true)
  await connected(2)
  await line.getByText('External captions on').waitFor()

  // Keep the peer's track playing but remove them from the speaker list.
  const demoted = await phrase()
  await page.evaluate(() => window.liveCaptions.floor(false))
  await late(demoted)
  await page.evaluate(() => window.liveCaptions.floor(true))
  await connected(3)
  const previous = await phrase()
  await language.selectOption('en')
  await line.waitFor({ state: 'detached' })
  await late(previous)
  await on.first().click()
  await consent()
  await connected(4)
  const leaving = await phrase()
  await button('Leave voice').click()
  await line.waitFor({ state: 'detached' })
  await button('Join voice').click()
  await on.first().waitFor()
  await late(leaving)
  await on.last().click()
  await prompt.getByText(endpoint).waitFor()
  await button('Cancel').click()
  await button('Disconnect').click()

  await page.evaluate(() => window.liveCaptions.call())
  await on.first().click()
  await consent()
  await connected(5)
  const call = 'Hello from the call'
  await reply(await phrase(), call)
  await line.getByText(call).waitFor()
  const long = await phrase(true)
  await off.last().click()
  await line.waitFor({ state: 'detached' })
  await late(long)
  await on.first().click()
  await consent()
  await connected(6)
  const hangup = await phrase()
  await button('Leave call').first().click()
  await page.locator('[data-remote-audio]').waitFor({ state: 'detached' })
  await late(hangup)
  const { captures, microphones, track } = await state()
  assert(captures.every(value => value === 'closed'))
  assert.equal(microphones, 0)
  assert.equal(track, 'live')
  assert(
    !(await page.evaluate(
      texts => texts.some(text => JSON.stringify([localStorage, sessionStorage]).includes(text)),
      [transcript, call, 'Stale result']
    ))
  )
  assert.deepEqual(errors, [])
  assert.deepEqual(unexpected, [])
  await page.evaluate(() => window.liveCaptions.close())
} catch (error) {
  console.error(
    errors,
    unexpected,
    { worklets },
    await page.evaluate(() => window.liveCaptions?.state())
  )
  console.error(await page.locator('body').innerText())
  throw error
} finally {
  server.stop(true)
  await browser.close()
}
