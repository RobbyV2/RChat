import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { OnboardingTour } from '../../components/onboarding/tour'
import { TourCard } from '../../components/onboarding/tour_card'
import { afterRegister, stepsFor } from '../onboarding'
import { useHome } from '../home_store'
import { INTRO_SEEN } from '../client/introduction'
import { useStore } from '../store'
import type { InstanceInfo } from '../types'
import { me } from './fixtures'
import { own } from './helpers/fixture'

const initial = useStore.getInitialState()
const previous = { ...initial }
const home = useHome.getInitialState()
const before = { ...home }
afterEach(() => {
  Object.assign(initial, previous)
  Object.assign(home, before)
})

function render() {
  return renderToStaticMarkup(
    <>
      <TourCard />
      <OnboardingTour />
    </>
  )
}

test('an unused account can opt in once ready, and guests and disabled sites see neither prompt', () => {
  own(localStorage.getItem(INTRO_SEEN), value => {
    if (value !== null) localStorage.setItem(INTRO_SEEN, value)
  })
  localStorage.removeItem(INTRO_SEEN)
  Object.assign(initial, {
    me: me('reader'),
    guest: false,
    settingsLoaded: true,
    readsReady: false,
    settings: { ...initial.settings, onboarding: true, backup_phrase: false },
    tour: null,
  })
  expect(render()).toBe('')
  home.owner = 'other'
  initial.readsReady = true
  expect(render()).toBe('')
  home.owner = 'reader'
  expect(render()).toContain('Take the tour')
  expect(render()).not.toContain('role="dialog"')
  initial.guest = true
  expect(render()).toBe('')
  initial.tour = afterRegister()
  expect(render()).toBe('')
  initial.guest = false
  initial.settings = { ...initial.settings, onboarding: false }
  expect(render()).toBe('')
})

test('the tour uses this site’s upload retention and labels just the current step', () => {
  Object.assign(initial, {
    me: me('reader', { is_site_admin: true }),
    guest: false,
    settingsLoaded: true,
    authExpired: false,
    activeDialog: null,
    settings: { ...initial.settings, onboarding: true, backup_phrase: false },
    tour: { ...afterRegister(), step: 1 },
    instance: { limits: { media_retention_secs: 172800 } } as InstanceInfo,
  })
  const html = render()
  expect(html).toContain('2 days')
  expect(html.match(/aria-current="step"/g)).toHaveLength(1)
  expect(html).toContain('Step 2 of ' + stepsFor({}).length)
  for (const label of ['Skip tour', 'Next', 'Back', 'Close']) expect(html).toContain(label)
})
