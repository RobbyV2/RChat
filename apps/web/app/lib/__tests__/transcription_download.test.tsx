import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NoticeStack } from '../../components/notice_stack'
import { TranscriptionSettings } from '../../components/transcription'
import { AccountProvider } from '../client/react'
import { createModelDownloads, modelDownloads } from '../transcription/download'
import { transcriptionOptions } from '../transcription/preferences'
import { memoryStorage } from './fixtures'
import { testAccount } from './test_account'

afterEach(() => memoryStorage.clear())

function pending() {
  const done = Promise.withResolvers<void>()
  const requests: { signal: AbortSignal; onProgress(fraction: number): void }[] = []
  return {
    done,
    requests,
    prepare(_model: string, options: (typeof requests)[number]) {
      requests.push(options)
      return done.promise
    },
  }
}

test('a shared download shows its real progress, reopens after dismissal and only continues the original request', async () => {
  const owner = testAccount('reader')
  const plan = transcriptionOptions(owner).state.get()
  const again = transcriptionOptions(testAccount('another')).state.get()
  const { done, requests, prepare } = pending()
  const draw = () => renderToStaticMarkup(<NoticeStack sessions={[owner]} />)
  const first = modelDownloads.start(plan, prepare)
  try {
    expect(requests).toHaveLength(1)
    requests[0].onProgress(0.37)
    const html = draw()
    expect(html).toContain('data-model-download')
    expect(html).toContain('>37%<')
    expect(html).toContain('role="progressbar" aria-label="Downloading Whisper" aria-valuenow="37"')
    expect(html).toContain('scaleX(0.37)')
    expect(html).toContain('aria-label="Dismiss"')
    expect(html).toContain('aria-label="Cancel download"')
    expect(html).not.toMatch(/motion-countdown|aria-modal|<dialog|reader|another/)
    const settings = renderToStaticMarkup(
      <AccountProvider session={owner}>
        <TranscriptionSettings />
      </AccountProvider>
    )
    expect(settings).toContain('Show download')
    expect(settings).not.toContain('Remove model')
    modelDownloads.jobs.get()[0].dismiss()
    requests[0].onProgress(0.61)
    expect(draw()).not.toContain('data-model-download')
    expect(requests[0].signal.aborted).toBe(false)
    expect(modelDownloads.reveal(plan)).toBe(true)
    expect(draw()).toContain('>61%<')
    expect(modelDownloads.jobs.get()[0].highlight).toBe(1)
    expect(await modelDownloads.start(again, prepare)).toBe(false)
    expect(modelDownloads.jobs.get()[0].highlight).toBe(2)
    expect(requests).toHaveLength(1)
  } finally {
    done.resolve()
    expect(await first).toBe(true)
  }
  expect(modelDownloads.reveal(plan)).toBe(false)
  expect(draw()).not.toContain('data-model-download')
})

test('Cancel stops the worker and a late completion cannot touch a replacement download', async () => {
  const downloads = createModelDownloads()
  const plan = transcriptionOptions(testAccount('reader')).state.get()
  const previous = pending()
  const first = downloads.start(plan, previous.prepare)
  const old = downloads.jobs.get()[0]
  old.cancel()
  expect(previous.requests[0].signal.aborted).toBe(true)
  expect(downloads.active(plan.prefs.model)).toBe(false)
  const retry = pending()
  const second = downloads.start(plan, retry.prepare)
  retry.requests[0].onProgress(0.25)
  previous.requests[0].onProgress(1)
  old.dismiss()
  previous.done.resolve()
  expect(await first).toBe(false)
  expect(downloads.jobs.get()).toMatchObject([{ percent: 25, hidden: false }])
  retry.done.reject(new Error('Couldn’t download'))
  await expect(second).rejects.toThrow('Couldn’t download')
  expect(downloads.jobs.get()).toEqual([])
})

test('a change of provider or an ended session revokes the job, including while hidden', async () => {
  for (const action of ['provider', 'session']) {
    const owner = testAccount(action)
    const options = transcriptionOptions(owner)
    const plan = options.state.get()
    const downloads = createModelDownloads()
    const { done, requests, prepare } = pending()
    const first = downloads.start(plan, prepare)
    downloads.jobs.get()[0].dismiss()
    if (action === 'session') owner.lifetime.endSession()
    else options.save({ provider: 'remote' })
    expect(requests[0].signal.aborted).toBe(true)
    expect(downloads.jobs.get()).toEqual([])
    expect(await downloads.start(plan, prepare)).toBe(false)
    expect(requests).toHaveLength(1)
    done.resolve()
    expect(await first).toBe(false)
  }
})
