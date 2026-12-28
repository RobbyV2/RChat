import { beforeEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { TourCard } from '../../components/onboarding/tour_card'
import { client } from '../client/client'
import { createIntroduction, INTRO_SEEN } from '../client/introduction'
import { AccountProvider } from '../client/react'
import { EMPTY_HOME, homeSetting, P2P_DM_INTRO, SITE_FILTER_NOTE } from '../home'
import { useHomeTips } from '../home_store'
import { afterRegister, dismissCard, onboardingValue, restoredTour, showTour } from '../onboarding'
import { dmWith, me, summary, user } from './fixtures'
import { own } from './helpers/fixture'
import { recordedWarnings } from './helpers/logs'
import { testAccount } from './test_account'

beforeEach(() => {
  own(client.device.introduction, previous => {
    client.device.introduction = previous
  })
  client.device.introduction = createIntroduction()
  own(globalThis.localStorage, previous => Object.assign(globalThis, { localStorage: previous }))
  const data = new Map<string, string>()
  Object.assign(globalThis, {
    localStorage: {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
      removeItem: (key: string) => data.delete(key),
    },
  })
})

function Tips() {
  return (
    <>
      {useHomeTips()
        .map(tip => tip.id)
        .join(',')}
    </>
  )
}

function account(name: string) {
  const session = testAccount(name, 'https://' + name + '.test')
  const store = session.store
  store.setState(s => ({
    settingsLoaded: true,
    readsReady: true,
    guest: false,
    settings: { ...s.settings, onboarding: true, backup_phrase: false },
    dms: [dmWith(1, user(name), { is_self: true })],
  }))
  const render = () => {
    Object.assign(store.getInitialState(), store.getState())
    Object.assign(session.home.useHome.getInitialState(), session.home.useHome.getState())
    return renderToStaticMarkup(
      <AccountProvider session={session}>
        <TourCard />
        <Tips />
      </AccountProvider>
    )
  }
  return { session, store, home: session.home, render }
}

test('a fresh self-DM is not activity, and no introduction escapes a loading or switching account', () => {
  const { render, store, home } = account('alice')
  expect(render()).toBe('')
  home.startSync()
  expect(render()).toContain('pin_dm,mark_read')
  expect(render()).toContain('Take the tour')
  store.setState({ readsReady: false })
  expect(render()).toBe('')
  store.setState({ settingsLoaded: false, readsReady: true })
  expect(render()).toBe('')
  store.setState({ settingsLoaded: true })
  home.loadHome('bob')
  expect(render()).toBe('')
  expect(client.device.introduction.seen()).toBe(false)
})

test('one dismissal reaches live accounts on other sites and survives reopening without sharing account data', () => {
  const a = account('alice')
  const b = account('bob')
  a.home.startSync()
  b.home.startSync()
  expect(b.render()).toContain('Take the tour')
  let changed = 0
  const stop = client.device.introduction.subscribe(() => changed++)
  a.home.hideTips()
  b.home.hideTips()
  stop()
  expect(changed).toBe(1)
  expect(a.render()).toBe('')
  expect(b.render()).toBe('')
  expect(createIntroduction().seen()).toBe(true)
  expect(localStorage.getItem(INTRO_SEEN)).toBe('1')
  expect(b.home.useHome.getState().prefs).toEqual(EMPTY_HOME)
  expect(b.store.getState().tour).toBeNull()
  expect(b.store.getState().notifyPrefs.desktop).toBe(false)
})

for (const activity of ['membership', 'conversation', 'note', 'visit', 'old tip', 'old tour']) {
  test('prior activity skips the optional introduction across accounts: ' + activity, () => {
    const a = account('alice')
    const b = account('bob')
    if (activity === 'membership')
      a.store.setState({ me: me('alice', { servers: [summary('club')] }) })
    if (activity === 'conversation') a.store.setState({ dms: [dmWith(2, user('carol'))] })
    if (activity === 'note')
      a.store.setState({ dms: [dmWith(1, user('alice'), { is_self: true, last_message_id: 6 })] })
    if (activity === 'visit' || activity === 'old tip')
      homeSetting.write(
        a.session.conn,
        {
          ...EMPTY_HOME,
          recents: activity === 'visit' ? [{ kind: 'dm', dmId: 9, at: 50 }] : [],
          tips: activity === 'old tip' ? ['pin_dm'] : [],
        },
        'alice'
      )
    if (activity === 'old tour') a.store.setState({ tour: dismissCard() })
    a.home.startSync()
    b.home.startSync()
    expect(a.render()).toBe('')
    expect(b.render()).toBe('')
    expect(b.home.useHome.getState().prefs).toEqual(EMPTY_HOME)
  })
}

test('privacy notices stay independent, and old progress can be replayed after another account skips', () => {
  const a = account('alice')
  const b = account('bob')
  a.home.startSync()
  b.home.startSync()
  a.home.hideTip(P2P_DM_INTRO)
  a.home.hideTip(SITE_FILTER_NOTE)
  expect(b.render()).toContain('Take the tour')
  a.store.getState().setTour(dismissCard())
  expect(b.render()).toBe('')
  const progress = { ...afterRegister(), step: 2 }
  const paused = restoredTour(onboardingValue(progress))
  expect(showTour(paused)).toBe(false)
  b.store.setState({ tour: paused })
  b.store.getState().showTour()
  expect(b.store.getState().tour).toEqual(progress)
  b.store.getState().setTour({ ...progress, done: true })
  b.store.getState().showTour()
  expect(b.store.getState().tour).toEqual(afterRegister())
  expect(b.home.useHome.getState().prefs.tips).toEqual([])
  expect(a.store.getState().tour).toEqual(dismissCard())
})

test('guidance stays dismissed across accounts in this tab when storage rejects the write', async () => {
  const a = account('alice')
  const b = account('bob')
  a.home.startSync()
  b.home.startSync()
  const denied = () => {
    throw new Error('private storage')
  }
  Object.assign(globalThis, { localStorage: { getItem: denied, setItem: denied } })
  const warnings = await recordedWarnings(() => a.home.hideTips())
  expect(warnings.length).toBe(1)
  expect(b.render()).toBe('')
  expect(createIntroduction().seen()).toBe(false)
})

test('other tabs refresh only for a device dismissal or cleared site data', () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window')
  own(previous, descriptor => {
    if (descriptor) Object.defineProperty(globalThis, 'window', descriptor)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  const page = new EventTarget()
  Object.defineProperty(globalThis, 'window', { configurable: true, value: page })
  const other = createIntroduction()
  const seen: boolean[] = []
  const stop = other.subscribe(() => seen.push(other.seen()))
  const changed = (key: string | null) =>
    page.dispatchEvent(Object.assign(new Event('storage'), { key }))
  changed('rchat_theme')
  client.device.introduction.dismiss()
  changed(INTRO_SEEN)
  localStorage.removeItem(INTRO_SEEN)
  changed(null)
  stop()
  changed(INTRO_SEEN)
  expect(seen).toEqual([true, false])
})
