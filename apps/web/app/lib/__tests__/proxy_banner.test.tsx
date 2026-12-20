import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NetworkNotice } from '../../components/network_banner'
import { type NetworkState, type ProxyEvent } from '../platform/network'
import { networkStatus, showNetwork, syncNetwork, waitForNetwork } from '../platform/network_status'

const notice = (issue: ProxyEvent) =>
  renderToStaticMarkup(<NetworkNotice issue={issue} open={() => {}} resume={() => {}} />)
const state: NetworkState = { held: null, settings: null, enabled: false, systemOnly: false }
afterEach(() => syncNetwork(state))

test('auth and connectivity banners never include credentials', () => {
  for (const kind of ['auth', 'unreachable', 'refused', 'previewsOff'] as const) {
    expect(notice({ kind })).toContain('Network settings')
    expect(notice({ kind })).toContain('role="alert"')
  }
  const blocked = notice({ kind: 'blocked', host: 'blocked.example', port: 443 })
  expect(blocked).toContain('Add an exception')
  expect(blocked).toContain('streamer')
  expect(blocked).toContain('blocked.example:443')
  expect(notice({ kind: 'ok' })).toBe('')
})

test('holds persist through unrelated success events, and paused traffic has a resume action', () => {
  for (const why of [
    'newer',
    'unreadable',
    'paused',
    'engine',
    'restart',
    'unsupported',
  ] as const) {
    syncNetwork({ ...state, held: why })
    showNetwork({ kind: 'ok' })
    expect(networkStatus.getState().issue).toEqual({ kind: 'held', why })
    const text = notice({ kind: 'held', why })
    expect(text.includes('Resume')).toBe(why === 'paused')
    expect(text.includes('Network settings')).toBe(why !== 'restart')
  }
})
test('held requests wait for release or cancellation and local requests remain available', async () => {
  syncNetwork({ ...state, held: 'paused' })
  const controller = new AbortController()
  const first = waitForNetwork('https://chat.example', controller.signal)
  const second = waitForNetwork('https://chat.example')
  expect(first instanceof Promise).toBe(true)
  expect(second instanceof Promise).toBe(true)
  expect(waitForNetwork('http://127.0.0.1:1430')).toBeUndefined()
  controller.abort(Error('cancelled'))
  await expect(first).rejects.toThrow('cancelled')
  syncNetwork(state)
  await second
  expect(waitForNetwork('https://chat.example')).toBeUndefined()
})

test('a hidden-site refusal does not hold unrelated requests', () => {
  syncNetwork(state)
  showNetwork({ kind: 'held', why: 'engine' })
  expect(waitForNetwork('https://chat.example')).toBeUndefined()
  showNetwork({ kind: 'ok' })
  expect(networkStatus.getState().issue).toBeNull()
})

test('Android port warning returns after an upstream error clears', () => {
  syncNetwork({ ...state, enabled: true, androidShared: true })
  expect(notice({ kind: 'androidShared' })).toContain(
    'Other apps on this phone can reach your proxy'
  )
  showNetwork({ kind: 'auth' })
  expect(networkStatus.getState().issue).toEqual({ kind: 'auth' })
  showNetwork({ kind: 'ok' })
  expect(networkStatus.getState().issue).toEqual({ kind: 'androidShared' })
})
