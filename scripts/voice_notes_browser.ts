// bun scripts/voice_notes_browser.ts. Set BROWSER to chromium, webkit or firefox.
// RCHAT_VOICE_AAC=1 exercises a browser's native AAC fallback by hiding WebM.
// RCHAT_VOICE_CLIPS keeps the synthetic samples for server media checks. For
// WebKit ports without MediaRecorder, point RCHAT_VOICE_INPUT at one of them.
import assert from 'node:assert/strict'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit, type Locator } from 'playwright-core'
import { serveBrowserCrypto } from './browser_crypto'
import { browserFixture } from './browser_fixture'

const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const js = await browserFixture('voice_notes')
const name = process.env.BROWSER ?? 'chromium'
assert(name === 'chromium' || name === 'webkit' || name === 'firefox')
const browser = await { chromium, webkit, firefox }[name].launch({
  executablePath: process.env.BROWSER_PATH ?? process.env[name.toUpperCase() + '_PATH'],
})

async function hold(target: Locator, item: Locator) {
  await target.scrollIntoViewIfNeeded()
  const box = await target.boundingBox()
  assert(box)
  const x = box.x + box.width / 2
  const y = box.y + box.height / 2
  if (name !== 'chromium') {
    const touches = [{ identifier: 1, clientX: x, clientY: y }]
    await target.dispatchEvent('touchstart', { touches })
    await item.waitFor()
    await target.dispatchEvent('touchend', { changedTouches: touches })
    return
  }
  const page = target.page()
  const session = await page.context().newCDPSession(page)
  try {
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
    await item.waitFor()
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  } finally {
    await session.detach()
  }
}

const page = await browser.newPage({
  hasTouch: true,
  serviceWorkers: 'block',
  viewport: { width: 1024, height: 768 },
})
const errors: Error[] = []
const requests: string[] = []
let uploads = 0
const transcript = 'Synthetic test transcript'
try {
  page.setDefaultTimeout(8000)
  page.setDefaultNavigationTimeout(30_000)
  page.on('pageerror', error => errors.push(error))
  const aac = process.env.RCHAT_VOICE_AAC === '1'
  if (aac)
    await page.addInitScript(() => {
      const can = MediaRecorder.isTypeSupported.bind(MediaRecorder)
      MediaRecorder.isTypeSupported = type => !type.includes('webm') && can(type)
    })
  await page.route('**/*', async route => {
    const request = route.request()
    const url = new URL(request.url())
    if (url.protocol === 'blob:' && url.origin === 'https://shown.test') return route.continue()
    if (url.href === 'https://shown.test/')
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><html data-theme="dark"><meta name="viewport" content="width=device-width"><style>${css}</style><body><script type="module" src="/bundle.js"></script>`,
      })
    if (url.href === 'https://shown.test/bundle.js')
      return route.fulfill({ contentType: 'application/javascript', body: js })
    if (url.href === 'https://shown.test/fixture/transcribe' && request.method() === 'POST') {
      const headers = request.headers()
      assert(!headers.authorization && !headers.cookie && !headers.referer)
      assert.match(headers['content-type'], /^multipart\/form-data/)
      uploads++
      return route.fulfill({ json: { text: transcript } })
    }
    if (request.resourceType() !== 'font') requests.push(url.href)
    return route.abort()
  })
  await serveBrowserCrypto(page)
  await page.goto('https://shown.test/')
  if (aac)
    assert(
      await page.evaluate(() => MediaRecorder.isTypeSupported('audio/mp4;codecs=mp4a.40.2')),
      'This browser does not support recording AAC'
    )
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const visit = (id: number) => page.evaluate(id => window.voiceNotes.visit(id), id)
  const state = () => page.evaluate(() => window.voiceNotes.state())
  const recorder = page.getByRole('dialog', { name: 'Voice message' })
  const mic = button('Record voice message')
  const field = page.locator('[data-composer=hosted]')
  const pending = page.locator('[data-pending-file]')
  const switchTabs = () =>
    page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { value: true, configurable: true })
      try {
        document.dispatchEvent(new Event('visibilitychange'))
      } finally {
        Reflect.deleteProperty(document, 'hidden')
        document.dispatchEvent(new Event('visibilitychange'))
      }
    })
  const stopped = async (starts: number) => {
    await recorder.waitFor({ state: 'detached' })
    await page.waitForFunction(() => window.voiceNotes.capture().tracks.every(s => s === 'ended'))
    assert.deepEqual(await page.evaluate(() => window.voiceNotes.capture()), {
      starts,
      tracks: Array(starts + 1).fill('ended'),
    })
  }
  const revoked = async (url: string) => {
    assert(url.startsWith('blob:'))
    const accessible = await page.evaluate(async url => !!(await fetch(url).catch(() => null)), url)
    assert(!accessible, 'Discarded audio is still readable via its object URL')
  }

  await mic.waitFor()
  assert.deepEqual(await page.evaluate(() => window.voiceNotes.capture()), {
    starts: 0,
    tracks: [],
  })
  await field.fill('Meet me at noon')
  await mic.click()
  const phone = { width: 320, height: 568 }
  let previewDuration: number | undefined
  const canRecord = await page.evaluate(() => typeof MediaRecorder === 'function')
  if (!canRecord) {
    await recorder.getByText(/Voice recording is unavailable/).waitFor()
    await button('Cancel').click()
    assert.deepEqual(await page.evaluate(() => window.voiceNotes.capture()), {
      starts: 0,
      tracks: [],
    })
    const file = process.env.RCHAT_VOICE_INPUT
    assert(file, 'Use RCHAT_VOICE_INPUT for playback on a browser without MediaRecorder')
    await page.setViewportSize(phone)
    await page.locator('[data-file-input]').setInputFiles({
      name: basename(file).replace(/^.*-voice-/, 'voice-'),
      mimeType: file.endsWith('.webm') ? 'audio/webm' : 'audio/mp4',
      buffer: Buffer.from(await Bun.file(file).arrayBuffer()),
    })
  } else {
    await recorder.getByText('Waiting for microphone access…').waitFor()
    await button('Cancel').click()
    await page.evaluate(() => window.voiceNotes.grant())
    await stopped(0)

    await page.evaluate(() => window.voiceNotes.deny(true))
    await mic.click()
    await recorder.getByText(/Allow microphone access/).waitFor()
    assert.equal((await page.evaluate(() => window.voiceNotes.capture())).starts, 0)
    await page.evaluate(() => window.voiceNotes.deny(false))
    await button('Record again').click()
    await button('Stop recording').waitFor()
    await switchTabs()
    await stopped(1)
    await mic.click()
    await button('Stop recording').waitFor()
    await visit(2)
    await stopped(2)
    assert.deepEqual((await state()).drafts, [])
    assert.equal(await field.inputValue(), '')
    await visit(1)
    await page.setViewportSize(phone)
    await button('Add to message').tap()
    await page
      .getByRole('dialog', { name: 'Add to message' })
      .getByText('Record voice message')
      .tap()
    const preview = recorder.locator('audio')
    const record = async (timer: RegExp) => {
      await recorder.getByRole('timer').filter({ hasText: timer }).waitFor()
      await button('Stop recording').tap()
      await preview.waitFor()
      assert.equal(await page.evaluate(() => window.voiceNotes.capture().tracks.at(-1)), 'ended')
      assert.deepEqual((await state()).drafts, [])
      await page.waitForFunction(() => Number.isFinite(document.querySelector('audio')?.duration))
      return preview.evaluate((el: HTMLAudioElement) => el.src)
    }
    const discarded = await record(/^0:0[1-9]/)
    await button('Record again').tap()
    await button('Stop recording').waitFor()
    await revoked(discarded)
    const previewUrl = await record(/^0:0[2-9]/)
    await switchTabs()
    assert.equal(await preview.evaluate((el: HTMLAudioElement) => el.src), previewUrl)
    previewDuration = await preview.evaluate((el: HTMLAudioElement) => el.duration)
    assert(previewDuration > 1 && previewDuration < 10, 'Unexpected voice duration')
    await button('Attach recording').tap()
    await stopped(4)
    await revoked(previewUrl)
  }
  await pending.waitFor()
  assert.deepEqual((await state()).sent, [])
  assert.deepEqual((await state()).drafts, ['d1'])
  assert.equal(await field.inputValue(), 'Meet me at noon')
  const sample = await page.evaluate(() => window.voiceNotes.sample())
  if (aac) assert.equal(sample.type, 'audio/mp4')
  assert(sample.matches)
  assert.equal(sample.problem, null)
  assert.match(sample.name, /^voice-\d{8}-\d{6}\.(webm|m4a)$/)
  const bytes = Buffer.from(sample.bytes)
  if (sample.name.endsWith('.webm')) {
    assert.equal(sample.type, 'audio/webm')
    assert(bytes.includes('A_OPUS') && bytes.includes('OpusHead'))
  } else {
    assert.equal(sample.type, 'audio/mp4')
    assert(bytes.includes('mp4a') && bytes.includes('stts') && !bytes.includes('moof'))
  }
  const clips = process.env.RCHAT_VOICE_CLIPS
  if (clips && canRecord) await Bun.write(join(clips, name + '-' + sample.name), bytes)
  console.log(name, sample.type, bytes.byteLength, 'bytes', previewDuration ?? 'imported')

  await visit(2)
  await pending.waitFor({ state: 'detached' })
  await visit(1)
  await pending.waitFor()
  await button('Send').tap()
  const player = page.getByRole('group', { name: 'Voice message' })
  const play = button('Play voice message')
  const audio = player.locator('audio')
  const seek = player.getByRole('slider', { name: 'Seek voice message' })
  const pause = button('Pause voice message')
  const source = () => audio.evaluate((el: HTMLAudioElement) => el.src)
  const advancing = () =>
    page.waitForFunction(() => {
      const el = document.querySelector('audio')
      return (
        el && !el.paused && !el.seeking && el.currentTime > 0.1 && el.currentTime < el.duration / 2
      )
    })
  const leave = async (original: string) => {
    const playing = await audio.elementHandle()
    const url = await source()
    await visit(2)
    await player.waitFor({ state: 'detached' })
    assert(await playing.evaluate((el: HTMLAudioElement) => el.paused))
    await revoked(original)
    if (url !== original) await revoked(url)
  }
  await play.waitFor()
  assert.deepEqual((await state()).sent, [[1, 'Meet me at noon']])
  assert.equal((await state()).reads, 0)
  assert(await seek.isDisabled())
  assert(await player.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  const aligned = await player.evaluate(el => {
    const bounds = (query: string) => el.querySelector(query)!.getBoundingClientRect()
    const center = (box: DOMRect) => box.y + box.height / 2
    const track = bounds('input[type=range]')
    const controls = Array.from(el.querySelectorAll('button, a'), node =>
      node.getBoundingClientRect()
    )
    const label = bounds('span[dir=ltr]')
    return {
      offsets: controls.map(box => center(box) - center(track)),
      labelOffset: label.x - track.x,
      labelBelow: label.top >= track.bottom,
      target: track.height,
    }
  })
  assert(
    aligned.offsets.every(offset => Math.abs(offset) <= 1),
    JSON.stringify(aligned)
  )
  assert(Math.abs(aligned.labelOffset) <= 1 && aligned.labelBelow, JSON.stringify(aligned))
  assert(aligned.target >= 44)
  await play.tap()
  await button('Cancel loading audio').tap()
  assert.equal((await state()).cancelled, true)
  await page.evaluate(() => window.voiceNotes.release())
  await play.waitFor()
  assert.equal(await audio.count(), 0)

  const item = page.getByRole('menuitem', { name: 'View transcript' })
  await hold(player, item)
  await item.tap()
  const prompt = page.getByRole('dialog', { name: 'Audio transcript' })
  await prompt.getByText(/audio stays on this device/i).waitFor()
  await button('Download and transcribe').waitFor()
  assert(await audio.evaluate((el: HTMLAudioElement) => el.paused && el.currentTime === 0))
  await button('Cancel').tap()
  assert.equal(uploads, 0)
  assert.deepEqual(requests, [])

  const bars = await player
    .locator('div:has(> input[type=range]) > svg path')
    .first()
    .elementHandle()
  const ticks = await bars.getAttribute('d')
  const original = await source()
  await play.tap()
  await pause.tap()
  const duration = await audio.evaluate((el: HTMLAudioElement) => el.duration)
  assert(Number.isFinite(duration) && duration > 1 && duration < 10)
  if (previewDuration) assert(Math.abs(previewDuration - duration) < 0.01)
  assert(Math.abs(Number(await seek.getAttribute('max')) - duration) < 0.01)
  await page.waitForFunction(({ bars, ticks }) => bars.getAttribute('d') !== ticks, { bars, ticks })
  await seek.click()
  await page.waitForFunction(() => {
    const el = document.querySelector('audio')!
    return !el.seeking && Math.abs(el.currentTime / el.duration - 0.5) < 0.1
  })
  await button('Playback speed, 1×').tap()
  assert.equal(await audio.evaluate((el: HTMLAudioElement) => el.playbackRate), 1.25)
  const speed = await button('Playback speed, 1.25×').evaluate(el => {
    const style = document.documentElement.style
    const zoom = style.getPropertyValue('--app-zoom')
    style.setProperty('--app-zoom', '2')
    const box = el.getBoundingClientRect()
    const label = el.firstElementChild!.getBoundingClientRect()
    style.setProperty('--app-zoom', zoom)
    return { label: label.width, target: box.width }
  })
  assert(speed.label <= speed.target + 1, JSON.stringify(speed))
  await play.tap()
  await page.waitForFunction(() => document.querySelector('audio')?.ended)
  await play.waitFor()
  assert.equal((await state()).reads, 2)

  // The fake endpoint exists only in this page's request handler. Verify
  // separate consent for each attempt, and the actual re-encoded audio.
  assert(await page.evaluate(() => window.voiceNotes.remote()))
  await player.click({ button: 'right' })
  await item.click()
  await prompt.getByText('https://shown.test/fixture/transcribe').waitFor()
  await button('Cancel').click()
  await button('View transcript').press('Enter')
  await prompt.getByText(/encrypted/).waitFor()
  assert.equal(uploads, 0)
  await button('Send this audio').tap()
  await prompt.getByRole('region', { name: 'Transcript' }).getByText(transcript).waitFor()
  await button('Copy transcript').waitFor()
  assert.equal(uploads, 1)
  const wav = await page.evaluate(() => window.voiceNotes.upload())
  assert.equal(wav.model, 'fixture-only')
  assert.equal(wav.name, 'audio.wav')
  const pcm = Buffer.from(wav.bytes)
  assert.equal(pcm.toString('ascii', 0, 4), 'RIFF')
  assert.equal(pcm.readUInt16LE(22), 1)
  assert.equal(pcm.readUInt32LE(24), 16000)
  assert(Math.abs((pcm.length - 44) / 32000 - duration) < 0.2)
  // The encoder and mono resampler should preserve the 440 Hz input tone.
  let cycles = 0
  for (let offset = 46; offset < pcm.length; offset += 2)
    if (pcm.readInt16LE(offset - 2) < 0 && pcm.readInt16LE(offset) >= 0) cycles++
  assert(Math.abs(cycles / duration - 440) < 25)
  await button('Close').tap()
  await prompt.waitFor({ state: 'detached' })
  assert.equal(await page.getByText(transcript).count(), 0)
  assert(
    !(await page.evaluate(
      values =>
        values.some(value => JSON.stringify([localStorage, sessionStorage]).includes(value)),
      [transcript, sample.name]
    ))
  )
  await play.tap()
  await advancing()
  await leave(original)

  // A fresh player must also handle a seek while playing. Some WebKit
  // ports claim the file is seekable but silently ignore currentTime.
  await visit(1)
  await play.tap()
  await pause.waitFor()
  const active = await source()
  await audio.evaluate((el: HTMLAudioElement) => {
    el.addEventListener('seeked', () => {
      el.dataset.seeked = String(el.currentTime / el.duration)
    })
  })
  await seek.click()
  await page.waitForFunction(() => {
    const el = document.querySelector('audio')
    return el && !el.paused && Math.abs(Number(el.dataset.seeked) - 0.5) < 0.1
  })
  await leave(active)

  // Replay after the native file reaches its end without any manual seeks.
  await visit(1)
  await play.tap()
  await page.waitForFunction(() => document.querySelector('audio')?.ended)
  const ended = await source()
  await play.tap()
  await advancing()
  await button('View transcript').tap()
  await prompt.waitFor()
  await leave(ended)
  await prompt.waitFor({ state: 'detached' })
  assert.equal(uploads, 1)
  await page.evaluate(() => window.voiceNotes.stop())
  assert.deepEqual(requests, [])
  assert.deepEqual(errors, [])
} catch (error) {
  console.error(errors, requests, await page.locator('body').innerText())
  console.error(
    await page.evaluate(() => {
      const el = document.querySelector('audio')
      return (
        el && {
          value: document.querySelector<HTMLInputElement>('[type=range]')?.value,
          duration: el.duration,
          currentTime: el.currentTime,
          seeking: el.seeking,
          paused: el.paused,
          readyState: el.readyState,
          seekable: Array.from({ length: el.seekable.length }, (_, i) => [
            el.seekable.start(i),
            el.seekable.end(i),
          ]),
          error: el.error?.message,
        }
      )
    })
  )
  const clips = process.env.RCHAT_VOICE_CLIPS
  if (clips) {
    const raw = await page.evaluate(() => window.voiceNotes?.raw())
    if (raw?.bytes.length) {
      console.log(raw.type)
      await Bun.write(join(clips, name + '-raw.bin'), Buffer.from(raw.bytes))
    }
  }
  throw error
} finally {
  await browser.close()
}
