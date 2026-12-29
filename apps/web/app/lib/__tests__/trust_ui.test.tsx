import { afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { memoryStorage } from './fixtures'
import { testAccount } from './test_account'
import { AccountProvider } from '../client/react'
import { checks } from '../trust/checks'
import { SOLVER_DEVICE_DEFAULTS, solverDevice } from '../trust/device'
import { Chip, TrustChip } from '../../components/trust/status_chip'
import { RegistrationCodeStep } from '../../components/registration_code'
import { SignInCheck } from '../../components/trust/solve_progress'
import { AccountTrustRow, DeviceCheckSettings } from '../../components/trust/trust_settings'
import { BootProxyNote, ProxyBanner } from '../../components/trust/proxy_banner'
import { setTime } from '../platform/time'
import { ManualTime } from './helpers/test_clock'
import { own } from './helpers/fixture'
import { ctxFor } from '../actions/ctx'
import { trustActions } from '../actions/trust'
import type { Target } from '../actions/types'

const ORIGIN = 'https://instance.test'

const running = (over: object = {}) => ({
  id: 7,
  origin: ORIGIN,
  account: 'alice',
  kind: 'general' as const,
  priority: 'foreground' as const,
  estimateMs: 4000,
  startedAt: 0,
  progress: 0.25,
  cancel: () => {},
  ...over,
})

afterEach(() => {
  checks.set({ running: null, paused: [] })
  memoryStorage.clear()
})

const at = (now: number) => {
  const clock = new ManualTime(now)
  own(setTime(clock), () => setTime())
}

const render = (node: React.ReactNode, account = testAccount('alice')) =>
  renderToStaticMarkup(<AccountProvider session={account}>{node}</AccountProvider>)

describe('the status chip', () => {
  test('shows a check that runs past a moment, with its progress and Cancel', () => {
    at(2000)
    checks.set({ running: running(), paused: [] })
    const html = render(<Chip phone={false} />)
    expect(html).toContain('role="status"')
    expect(html).toContain('aria-live="polite"')
    expect(html).toContain('role="progressbar"')
    expect(html).toContain('aria-label="Checking this device"')
    expect(html).toContain('aria-valuenow="25"')
    expect(html).toContain('Checking this device')
    expect(html).toContain('title="Cancel the device check"')
    expect(html).toContain('data-long-press')
    expect(html).toContain('flex-wrap')
    expect(html).toContain('wrap-anywhere')
  })

  test('shows nothing for a short check, and nothing when idle', () => {
    at(500)
    checks.set({ running: running({ estimateMs: 300 }), paused: [] })
    expect(render(<Chip phone={false} />)).toBe('')
    checks.set({ running: null, paused: [] })
    expect(render(<Chip phone={false} />)).toBe('')
  })

  test('says a cancelled check paused this account, with Resume', () => {
    checks.set({ running: null, paused: [ORIGIN] })
    const html = render(<Chip phone={false} />)
    expect(html).toContain('This account can&#x27;t load new things until the check finishes.')
    expect(html).toContain('Resume')
  })

  test('a page drawn before it knows its width draws the phone chip, not the sidebar one', () => {
    at(2000)
    checks.set({ running: running(), paused: [] })
    expect(render(<TrustChip />)).toBe('')
    expect(render(<TrustChip phone />)).toContain('data-trust-chip')
  })
})

describe('the sign-in check', () => {
  test('the registration check follows Continue before the alternative sign-up action', () => {
    at(2000)
    checks.set({ running: running({ kind: 'signin' }), paused: [] })
    const html = render(
      <RegistrationCodeStep initial="" required={false} onChecked={() => {}} onSkip={() => {}} />
    )
    expect(html).toMatch(/Continue<\/button><div[^>]*data-signin-check/)
    expect(html.indexOf('data-signin-check')).toBeLessThan(html.indexOf('Sign up without a code'))
  })

  test('shows under the button for a sign-in check of this instance only', () => {
    at(2000)
    checks.set({ running: running({ kind: 'signin' }), paused: [] })
    const html = renderToStaticMarkup(<SignInCheck origin={ORIGIN} />)
    expect(html).toContain('Checking, about')
    expect(html).toContain('role="progressbar"')
    expect(html).toContain('Cancel')
    expect(renderToStaticMarkup(<SignInCheck origin="https://other.test" />)).toBe('')
    checks.set({ running: running(), paused: [] })
    expect(renderToStaticMarkup(<SignInCheck origin={ORIGIN} />)).toBe('')
  })
})

describe('the settings rows', () => {
  test('this device: the speed choices, renewing ahead, and what the last check measured', () => {
    solverDevice.write({ ...SOLVER_DEVICE_DEFAULTS, lastMs: 412, path: 'js-workers' })
    const html = render(<DeviceCheckSettings />)
    for (const text of [
      'This device',
      'Puzzle speed',
      'Use all cores but one',
      'Use half the cores',
      'Use one core',
      'Get new tokens before they run out',
      'The last check took 0.4 s on this device.',
      'Solver: compatible',
    ])
      expect(html).toContain(text)
    expect(html).toContain('id="row-user_trust_device"')
  })

  test("the account's row says the instance asks nothing when it asks nothing", () => {
    const html = render(<AccountTrustRow />)
    expect(html).toContain('Proof of work')
    expect(html).toContain('No token needed')
    expect(html).not.toContain('Renew now')
    expect(html).toContain('class="streamer')
  })
})

describe('a proxy in front of the instance', () => {
  test('the banner and the loading screen say what to do, and name the instance as a name', () => {
    const account = testAccount('alice')
    expect(render(<ProxyBanner />, account)).toBe('')
    account.conn.trust.noteProxyPage(true)
    for (const html of [render(<ProxyBanner />, account), render(<BootProxyNote />, account)]) {
      expect(html).toContain('data-proxy-banner')
      expect(html).toContain('is checking browsers and blocks this app.')
      expect(html).toContain('Open in browser')
      expect(html).toContain('class="streamer')
    }
    account.conn.trust.noteProxyPage(false)
    expect(render(<BootProxyNote />, account)).toBe('')
  })
})

describe('the actions', () => {
  const ids = (target: Target) => {
    const account = testAccount('alice')
    const ctx = ctxFor(account.store.getState(), target, 'menu', account)
    return trustActions.filter(a => a.available(ctx)).map(a => a.id)
  }

  test('the chip menu has Cancel and Settings while a check runs', () => {
    checks.set({ running: running(), paused: [] })
    expect(ids({ kind: 'trust', where: 'chip' })).toEqual(['trust.cancel', 'trust.settings'])
  })

  test('an instance that asks nothing has no renew or status', () => {
    expect(ids({ kind: 'trust', where: 'account' })).toEqual(['trust.copy_status'])
    expect(ids({ kind: 'none' })).toEqual([])
  })
})
