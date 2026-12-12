import { expect, test } from 'bun:test'
import { MediaChoices } from '../negotiation'

function capture() {
  const track = Object.assign(new EventTarget(), {
    readyState: 'live',
    stop() {
      this.readyState = 'ended'
    },
  })
  return track as unknown as MediaStreamTrack
}

test('the first capture needs approval, cancellation retries, and a new call asks again', async () => {
  const media = new MediaChoices()
  const sent: MediaStreamTrack[] = []
  const selected = (track: MediaStreamTrack) =>
    media.pickCamera(
      async () => track,
      t => void sent.push(t)
    )
  const first = capture()
  const canceled = selected(first)
  await Promise.resolve()
  expect(media.preview.prompt.getState()?.track).toBe(first)
  expect(sent).toEqual([])
  media.preview.prompt.getState()?.finish(false)
  await canceled
  expect(first.readyState).toBe('ended')

  const next = capture()
  const shared = selected(next)
  await Promise.resolve()
  media.preview.prompt.getState()?.finish(true)
  await shared
  expect(sent).toEqual([next])
  media.camera.cancel()
  const again = capture()
  await selected(again)
  expect(sent).toEqual([next, again])

  media.cancelPickers()
  const final = capture()
  const pending = selected(final)
  await Promise.resolve()
  expect(media.preview.prompt.getState()?.track).toBe(final)
  media.cancelPickers()
  await pending
  expect(final.readyState).toBe('ended')
  expect(sent).toEqual([next, again])
})

test('revocation or a camera ending closes the preview and invalidates its confirmation', async () => {
  const media = new MediaChoices()
  const sent: MediaStreamTrack[] = []
  for (const reason of ['revoked', 'ended']) {
    const track = capture()
    const pending = media.pickCamera(
      async () => track,
      t => void sent.push(t)
    )
    await Promise.resolve()
    const prompt = media.preview.prompt.getState()
    expect(prompt?.track).toBe(track)
    if (reason === 'revoked') media.set(false, true)
    else track.dispatchEvent(new Event('ended'))
    media.set(true, true)
    prompt?.finish(true)
    await pending
    expect(media.preview.prompt.getState()).toBeNull()
    expect(track.readyState).toBe('ended')
  }
  expect(sent).toEqual([])
})

test('leaving after confirming but before the capture is installed releases it', async () => {
  const media = new MediaChoices()
  const sent: MediaStreamTrack[] = []
  const track = capture()
  const pending = media.pickCamera(
    async () => track,
    t => void sent.push(t)
  )
  await Promise.resolve()
  media.preview.prompt.getState()?.finish(true)
  media.cancelPickers()
  await pending
  expect(track.readyState).toBe('ended')
  expect(sent).toEqual([])
})

test('switching a live camera asks again and cancel keeps the current capture', async () => {
  const media = new MediaChoices()
  const sent: MediaStreamTrack[] = []
  const select = (track: MediaStreamTrack, switching = false) =>
    media.pickCamera(
      async () => track,
      t => void sent.push(t),
      switching
    )
  const first = capture()
  const initial = select(first)
  await Promise.resolve()
  expect(media.preview.prompt.getState()?.switching).toBe(false)
  media.preview.prompt.getState()?.finish(true)
  await initial

  const other = capture()
  const switchTo = select(other, true)
  await Promise.resolve()
  expect(media.preview.prompt.getState()?.switching).toBe(true)
  media.preview.prompt.getState()?.finish(false)
  await switchTo
  expect(sent).toEqual([first])
  expect(first.readyState).toBe('live')
  expect(other.readyState).toBe('ended')
})
