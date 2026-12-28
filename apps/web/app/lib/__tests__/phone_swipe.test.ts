import { expect, test } from 'bun:test'
import { beginPhoneBack, handleAndroidBack } from '../../components/mobile_bridge'
import { accountHistoryState, accountRouteState } from '../client/account_paths'
import { client } from '../client/client'
import { markLayer, markTopDialog } from '../layer_focus'
import { watchBackSwipes } from '../phone_swipe'
import { own } from './helpers/fixture'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

function install(key: string, value: unknown) {
  own(Object.getOwnPropertyDescriptor(globalThis, key), previous => {
    if (previous) Object.defineProperty(globalThis, key, previous)
    else Reflect.deleteProperty(globalThis, key)
  })
  Object.defineProperty(globalThis, key, { value, configurable: true })
}

function phone() {
  const account = testAccount('reader')
  own(client.shown, shown => (client.shown = shown))
  client.shown = () => account
  const actions: string[] = []
  const history = { state: {} as object, length: 8, back: () => actions.push('back') }
  const previous = { sameDocument: true }
  const navigation = { currentEntry: { index: 1 }, entries: () => [previous, {}] }
  const win = Object.assign(new EventTarget(), {
    history,
    innerWidth: 390,
    navigator: { maxTouchPoints: 1 },
    navigation: navigation as typeof navigation | undefined,
  })
  win.addEventListener('keydown', () => actions.push('escape'))
  install('window', win)
  install('document', { querySelectorAll: () => [] })
  install('KeyboardEvent', Event)
  install(
    'HTMLDialogElement',
    class extends EventTarget {
      contains = () => false
    }
  )
  return { account, actions, history, previous, navigation, win }
}

function gestures() {
  const app = phone()
  // A touch target with the document's listeners, so the test drives the actual
  // cancelable move and touchend listeners, including their removal.
  class Surface extends EventTarget {
    selected = false
    control = ''
    scrollWidth = 390
    clientWidth = 390
    documentElement = { hasAttribute: () => false }
    getSelection = () => ({ isCollapsed: !this.selected })
    querySelectorAll = () => []
    closest = (selector: string) => this.control && selector.split(', ').includes(this.control)
  }
  const surface = new Surface()
  install('Element', Surface)
  install('document', surface)
  install('getComputedStyle', () => ({ overflowX: 'auto' }))
  const stop = own(
    watchBackSwipes(() => beginPhoneBack(app.account, true)),
    stop => stop()
  )
  const send = (kind: string, x: number, y = 160, cancelable = true, fingers = 1) => {
    const touch = { clientX: x, clientY: y, identifier: 1 }
    const event = Object.assign(new Event('touch' + kind, { cancelable }), {
      touches: kind === 'end' ? [] : Array(fingers).fill(touch),
      changedTouches: [touch],
    })
    surface.dispatchEvent(event)
    return event.defaultPrevented
  }
  const swipe = (start: number, end: number) => {
    send('start', start)
    const claimed = send('move', end)
    send('end', end)
    return claimed
  }
  return { ...app, surface, send, swipe, stop }
}

test('an inward swipe from either edge goes back once on release, leaving the middle to drawers', () => {
  const { send, swipe, actions, stop } = gestures()
  expect(swipe(312, 80)).toBe(false)
  expect(swipe(90, 290)).toBe(false)
  send('start', 380)
  expect(send('move', 375)).toBe(false)
  expect(send('move', 290)).toBe(true)
  expect(actions).toEqual([])
  send('end', 280)
  send('end', 280)
  expect(actions).toEqual(['back'])
  expect(swipe(8, 100)).toBe(true)
  expect(actions).toEqual(['back', 'back'])
  stop()
  expect(swipe(380, 200)).toBe(false)
})

test('scrolling, diagonals, short drags, reversals and canceled or native gestures never commit', () => {
  const { actions, send, swipe, win } = gestures()
  swipe(380, 340)
  for (const [x, y] of [
    [380, 200],
    [350, 185],
    [390, 160],
  ]) {
    send('start', 365)
    expect(send('move', x, y)).toBe(false)
    send('move', 200)
    send('end', 200)
  }
  for (const cancel of [
    () => send('cancel', 250),
    () => send('move', 250, 160, false),
    () => send('move', 250, 160, true, 2),
    () => win.dispatchEvent(new Event('popstate')),
    () => win.dispatchEvent(new Event('blur')),
    () => send('end', 380),
    () => send('end', 250, 360),
  ]) {
    send('start', 380)
    send('move', 280)
    cancel()
    send('end', 250)
  }
  expect(actions).toEqual([])
})

test('controls, selections, calls, galleries and horizontally scrolling content keep their touch', () => {
  const { actions, surface, swipe } = gestures()
  for (const control of [
    'input',
    'textarea',
    'button',
    '[data-composer-box]',
    '[aria-roledescription="carousel"]',
    '.stage',
    '[data-media-lightbox]',
  ]) {
    surface.control = control
    expect(swipe(380, 200)).toBe(false)
  }
  surface.control = ''
  surface.selected = true
  expect(swipe(380, 200)).toBe(false)
  surface.selected = false
  surface.scrollWidth = 600
  expect(swipe(380, 200)).toBe(false)
  surface.scrollWidth = 390
  surface.dispatchEvent(new Event('scroll'))
  expect(swipe(380, 200)).toBe(false)
  expect(actions).toEqual([])
})

test('a message selection or edit keeps the conversation in place', () => {
  const { account, actions, swipe } = gestures()
  account.store.getState().startSelection('c1')
  expect(swipe(380, 200)).toBe(false)
  account.store.setState({ selection: null, editing: { key: 'c1', id: 1, text: 'Unsent' } })
  expect(swipe(380, 200)).toBe(false)
  expect(actions).toEqual([])
})

test('a dialog that consumes or refuses dismissal gets the whole swipe', () => {
  const { account, actions } = phone()
  const dismiss = own(markLayer({} as Element), off => off())
  beginPhoneBack(account, false)?.()
  expect(actions).toEqual(['escape'])
  const modal = new HTMLDialogElement()
  modal.addEventListener('cancel', () => actions.push('cancel'))
  const leave = own(markTopDialog(modal), off => off())
  beginPhoneBack(account, false)?.()
  expect(actions).toEqual(['escape', 'cancel'])
  leave()
  dismiss()
  beginPhoneBack(account, false)?.()
  expect(actions).toEqual(['escape', 'cancel', 'back'])
})

test('a native Android edge gesture consumed by a submenu stays on its current page', async () => {
  const { actions, win } = phone()
  install('document', { querySelectorAll: () => [{}] })
  win.addEventListener('keydown', e => e.preventDefault())
  await handleAndroidBack(
    true,
    () => true,
    () => actions.push('exit')
  )
  expect(actions).toEqual(['escape'])
})

test('a fresh layer, changed session or native Android Back supersedes an in-progress swipe', async () => {
  const { account, actions, history } = phone()
  const start = () => beginPhoneBack(account, true)!
  const covered = start()
  const leave = own(markLayer({} as Element), off => off())
  covered()
  leave()
  const replaced = start()
  history.state = {}
  replaced()
  const expired = start()
  account.lifetime.endSession()
  expired()
  const native = start()
  await handleAndroidBack(
    true,
    () => true,
    () => actions.push('exit')
  )
  native()
  expect(actions).toEqual(['back'])
})

test('external and missing predecessors are left alone regardless of browser history length', () => {
  const { account, navigation, previous, actions } = phone()
  previous.sameDocument = false
  expect(beginPhoneBack(account, true)).toBeNull()
  navigation.currentEntry.index = 0
  expect(beginPhoneBack(account, true)).toBeNull()
  expect(actions).toEqual([])
})

test('old browsers only pop known app entries', () => {
  const { account, history, actions, win } = phone()
  win.navigation = undefined
  expect(beginPhoneBack(account, true)).toBeNull()
  const owner = accountHistoryState(account, null)
  history.state = { ...owner, rchatPhone: { page: 'you', local: null } }
  beginPhoneBack(account, false)?.()
  history.state = { ...owner, rchatLetterPane: { depth: 1 } }
  beginPhoneBack(account, true)?.()
  expect(actions).toEqual(['back', 'back'])
})

test('legacy route markers follow only pushes and replacements within the same account', () => {
  const { account, history, actions, win } = phone()
  const owner = accountHistoryState(account, null)!
  history.state = owner
  expect(accountRouteState(account, 'push')).toEqual(owner)
  win.navigation = undefined
  expect(accountRouteState(account, 'replace')).toEqual(owner)
  history.state = accountRouteState(account, 'push')!
  expect(history.state).toEqual({ ...owner, rchatBack: true })
  expect(accountRouteState(account, 'replace')).toEqual(history.state)
  beginPhoneBack(account, true)?.()
  expect(actions).toEqual(['back'])
  history.state = { ...history.state, rchatOrigin: 'https://another.test' }
  expect(beginPhoneBack(account, true)).toBeNull()
  expect(accountRouteState(account, 'push')).toEqual(owner)
  history.state = {}
  expect(accountRouteState(account, 'push')).toEqual(owner)
})

test('a phone tab covers a peer panel, which in turn covers the local conversation', () => {
  const { account, actions } = phone()
  const peer = createPeerFixture(account, 'reader')
  peer.useP2p.setState({ account: 'reader', home: true, panel: 'search' })
  beginPhoneBack(account, false)?.()
  expect(peer.useP2p.getState().panel).toBe('search')
  beginPhoneBack(account, true)?.()
  expect(peer.useP2p.getState()).toMatchObject({ home: true, panel: null })
  beginPhoneBack(account, true)?.()
  expect(peer.useP2p.getState().home).toBe(false)
  expect(actions).toEqual(['back'])
})
