import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HiddenMirrors, MirrorConsent } from '../../components/admin/hidden_mirrors'
import { mirrorAddress } from '../admin/hidden_mirrors'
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
