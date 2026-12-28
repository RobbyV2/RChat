import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HiddenMirrors, MirrorConsent } from '../../components/admin/hidden_mirrors'
import { mirrorAddress, mirrorInventory, verifyMirror } from '../admin/hidden_mirrors'
import { createApi } from '../api'
import { ACCEPT, decode, encode, MEDIA_TYPE } from '../api/protobuf'
import { sendTo } from '../asks'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

const tor = {
  network: 'tor',
  origin: 'http://bqgaydambqgaydambqgaydambqgaydambqgaydambqgaydambqgctzyd.onion',
  verified_until: null,
}
const i2p = {
  network: 'i2p',
  origin: 'http://' + 'a'.repeat(52) + '.b32.i2p',
  verified_until: null,
}

test('operator checks negotiate without replay and bound both response representations', async () => {
  const session = { api: createApi('https://chat.example/api') }
  const checked = { ...tor, verified_until: 123 }
  const large = { mirrors: [tor], padding: '\0'.repeat(800) }
  expect(encode(large).length).toBeLessThan(4096)
  expect(JSON.stringify(large).length).toBeGreaterThan(4096)
  const answers = [{ mirrors: [tor] }, checked, large]
  const calls: RequestInit[] = []
  own(globalThis.fetch, before => {
    globalThis.fetch = before
  })
  globalThis.fetch = (async (_input, init) => {
    calls.push(init!)
    return new Response(encode(answers.shift()), { headers: { 'Content-Type': MEDIA_TYPE } })
  }) as typeof fetch
  expect(await sendTo(session, mirrorInventory())).toEqual([tor])
  expect(await sendTo(session, verifyMirror(tor))).toEqual(checked)
  await expect(sendTo(session, mirrorInventory())).rejects.toThrow()
  expect(calls).toHaveLength(3)
  for (const call of calls) {
    expect(new Headers(call.headers).get('Accept')).toBe(ACCEPT)
    expect(call.credentials).toBe('omit')
    expect(call.redirect).toBe('error')
  }
  expect(new Headers(calls[1].headers).get('Content-Type')).toBe(MEDIA_TYPE)
  expect(decode(calls[1].body as Uint8Array)).toEqual({
    origin: tor.origin,
    publish: true,
  })
})

test('the operator reviews an exact address, public association and latency before each check', () => {
  const now = 1_800_000_000
  testClock(now * 1000)
  for (const mirror of [tor, i2p]) {
    expect(mirrorAddress(mirror)).toBe(true)
    const draw = (verified_until: number | null) =>
      renderToStaticMarkup(
        <MirrorConsent
          mirror={{ ...mirror, verified_until }}
          disabled={false}
          approve={() => {
            throw new Error('initial render authorized publication')
          }}
        />
      )
    const page = draw(null)
    expect(page).toContain(mirror.origin)
    expect(page).toContain(mirror.network === 'tor' ? '45 seconds' : '90 seconds')
    expect(page).toContain('publicly link this address')
    expect(page).toContain('Verify and publish')
    expect(page).toMatch(/<button[^>]*disabled/)
    expect(page).not.toContain(' checked=')
    expect(page).not.toContain('href=')
    expect(page).not.toContain('src=')
    expect(draw(now)).toContain('No current verification')
    expect(draw(now + 1)).toContain('Last verified for use until')
  }
})

test('a disabled or remote panel never offers a verification action or an arbitrary proxy input', () => {
  const markup = renderToStaticMarkup(<HiddenMirrors enabled={false} refresh={() => {}} />)
  expect(markup).toContain('primary HTTPS site')
  expect(markup).toContain('24 hours')
  expect(markup).not.toContain('Verify and publish')
  expect(markup).not.toContain('<input')
  for (const origin of [
    tor.origin + ':80',
    tor.origin + '/',
    tor.origin + '?redirect=1',
    tor.origin.toUpperCase(),
    'https://chat.example',
    'http://127.0.0.1:9050',
    i2p.origin,
  ])
    expect(mirrorAddress({ ...tor, origin })).toBe(false)
  expect(mirrorAddress({ ...i2p, origin: i2p.origin.replace('a.b32.', 'b.b32.') })).toBe(false)
  expect(mirrorAddress({ ...tor, network: 'other' })).toBe(false)
})
