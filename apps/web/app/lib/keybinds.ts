// The keys of the app's own actions: one table with each action's name and default keys. The keys
// a person binds are kept with the voice keys in the voice input setting, one list per action, so
// a key belongs to one action at a time. On the web an action whose default key the browser keeps
// for itself (its tabs, its history, its downloads) starts unbound; the desktop app binds it.

import type { Bind, KeyBind } from './voice_input'

export const APP_ACTIONS = [
  'channelUp',
  'channelDown',
  'unreadUp',
  'unreadDown',
  'mentionUp',
  'mentionDown',
  'serverUp',
  'serverDown',
  'historyBack',
  'historyForward',
  'railHome',
  'rail1',
  'rail2',
  'rail3',
  'rail4',
  'rail5',
  'rail6',
  'rail7',
  'rail8',
  'palette',
  'shortcuts',
  'accounts',
  'account1',
  'account2',
  'account3',
  'account4',
  'account5',
  'account6',
  'account7',
  'account8',
  'account9',
  'accountNext',
  'accountPrev',
  'accountLast',
  'accountPing',
] as const
export type AppAction = (typeof APP_ACTIONS)[number]

export type AppSection = 'navigation' | 'accounts' | 'app'

export interface AppActionInfo {
  label: string
  section: AppSection
  // It works while a dialog is open.
  inDialogs: boolean
}

// The accounts of the switcher by their place in it, first to ninth.
export const ACCOUNT_SLOTS = [
  'account1',
  'account2',
  'account3',
  'account4',
  'account5',
  'account6',
  'account7',
  'account8',
  'account9',
] as const satisfies readonly AppAction[]

export const APP_ACTION_INFO: Record<AppAction, AppActionInfo> = {
  channelUp: { label: 'Go to the channel above', section: 'navigation', inDialogs: false },
  channelDown: { label: 'Go to the channel below', section: 'navigation', inDialogs: false },
  unreadUp: { label: 'Go to the unread channel above', section: 'navigation', inDialogs: false },
  unreadDown: { label: 'Go to the unread channel below', section: 'navigation', inDialogs: false },
  mentionUp: {
    label: 'Go to the channel above that mentions you',
    section: 'navigation',
    inDialogs: false,
  },
  mentionDown: {
    label: 'Go to the channel below that mentions you',
    section: 'navigation',
    inDialogs: false,
  },
  serverUp: { label: 'Go to the server above', section: 'navigation', inDialogs: false },
  serverDown: { label: 'Go to the server below', section: 'navigation', inDialogs: false },
  historyBack: {
    label: 'Go back to the place viewed before',
    section: 'navigation',
    inDialogs: false,
  },
  historyForward: {
    label: 'Go forward to the place viewed after',
    section: 'navigation',
    inDialogs: false,
  },
  railHome: { label: 'Go home', section: 'navigation', inDialogs: false },
  rail1: { label: 'Go to the first server in the rail', section: 'navigation', inDialogs: false },
  rail2: { label: 'Go to the second server in the rail', section: 'navigation', inDialogs: false },
  rail3: { label: 'Go to the third server in the rail', section: 'navigation', inDialogs: false },
  rail4: { label: 'Go to the fourth server in the rail', section: 'navigation', inDialogs: false },
  rail5: { label: 'Go to the fifth server in the rail', section: 'navigation', inDialogs: false },
  rail6: { label: 'Go to the sixth server in the rail', section: 'navigation', inDialogs: false },
  rail7: {
    label: 'Go to the seventh server in the rail',
    section: 'navigation',
    inDialogs: false,
  },
  rail8: { label: 'Go to the eighth server in the rail', section: 'navigation', inDialogs: false },
  palette: { label: 'Open the command palette', section: 'app', inDialogs: true },
  shortcuts: { label: 'Show the keyboard shortcuts', section: 'app', inDialogs: false },
  accounts: { label: 'Switch account', section: 'accounts', inDialogs: true },
  ...(Object.fromEntries(
    Array.from({ length: 9 }, (_, i) => [
      `account${i + 1}`,
      { label: `Switch to account ${i + 1}`, section: 'accounts', inDialogs: false },
    ])
  ) as Record<(typeof ACCOUNT_SLOTS)[number], AppActionInfo>),
  accountNext: { label: 'Switch to the next account', section: 'accounts', inDialogs: false },
  accountPrev: { label: 'Switch to the previous account', section: 'accounts', inDialogs: false },
  accountLast: { label: 'Switch back to the last account', section: 'accounts', inDialogs: false },
  accountPing: {
    label: 'Go to the newest ping on another account',
    section: 'accounts',
    inDialogs: false,
  },
}

export interface Platform {
  apple: boolean
  // Inside the desktop app, where the browser's own keys are not in the way.
  desktop: boolean
}

const key = (
  code: string,
  mods: Partial<Record<'ctrl' | 'shift' | 'alt' | 'meta', boolean>> = {}
): KeyBind => ({
  kind: 'key',
  code,
  ctrl: mods.ctrl ?? false,
  shift: mods.shift ?? false,
  alt: mods.alt ?? false,
  meta: mods.meta ?? false,
})

// Ctrl, or Cmd on Apple devices.
const mod = (apple: boolean, rest: Partial<Record<'shift' | 'alt', boolean>> = {}) => ({
  ...rest,
  ctrl: !apple,
  meta: apple,
})

// The rail's numbered entries after home, in order: a folder counts as one.
export const RAIL_SLOTS = [
  'rail1',
  'rail2',
  'rail3',
  'rail4',
  'rail5',
  'rail6',
  'rail7',
  'rail8',
] as const satisfies readonly AppAction[]

// Keys a browser keeps for its tabs: bound only in the desktop app.
const desktopOnly = (desktop: boolean, bind: KeyBind) => (desktop ? [bind] : [])

export const appDefaults = ({ apple, desktop }: Platform): Record<AppAction, Bind[]> => ({
  channelUp: [key('ArrowUp', { alt: true })],
  channelDown: [key('ArrowDown', { alt: true })],
  unreadUp: [key('ArrowUp', { alt: true, shift: true })],
  unreadDown: [key('ArrowDown', { alt: true, shift: true })],
  mentionUp: [key('ArrowUp', mod(apple, { alt: true, shift: true }))],
  mentionDown: [key('ArrowDown', mod(apple, { alt: true, shift: true }))],
  serverUp: [key('ArrowUp', mod(apple, { alt: true }))],
  serverDown: [key('ArrowDown', mod(apple, { alt: true }))],
  // Browsers go back and forward with these keys.
  historyBack: desktopOnly(
    desktop,
    apple ? key('BracketLeft', mod(apple)) : key('ArrowLeft', { alt: true })
  ),
  historyForward: desktopOnly(
    desktop,
    apple ? key('BracketRight', mod(apple)) : key('ArrowRight', { alt: true })
  ),
  railHome: desktopOnly(desktop, key('Digit1', mod(apple))),
  ...(Object.fromEntries(
    RAIL_SLOTS.map((slot, i) => [slot, desktopOnly(desktop, key(`Digit${i + 2}`, mod(apple)))])
  ) as Record<(typeof RAIL_SLOTS)[number], Bind[]>),
  palette: [key('KeyK', mod(apple))],
  shortcuts: [key('Slash', mod(apple))],
  accounts: [key('KeyL', mod(apple, { shift: true }))],
  // Ctrl+Shift+1 to 9; Cmd+Option+1 to 9 on Apple devices, where Cmd+Shift+3 and 4 take screenshots.
  ...(Object.fromEntries(
    ACCOUNT_SLOTS.map((slot, i) => [
      slot,
      [key(`Digit${i + 1}`, apple ? { meta: true, alt: true } : { ctrl: true, shift: true })],
    ])
  ) as Record<(typeof ACCOUNT_SLOTS)[number], Bind[]>),
  // Safari and Chrome switch tabs with Cmd+Shift+[ and ].
  accountNext: apple && !desktop ? [] : [key('BracketRight', mod(apple, { shift: true }))],
  accountPrev: apple && !desktop ? [] : [key('BracketLeft', mod(apple, { shift: true }))],
  // Browsers open their downloads and developer tools with Ctrl+J and Ctrl+Shift+J.
  accountLast: desktopOnly(desktop, key('KeyJ', mod(apple))),
  accountPing: desktopOnly(desktop, key('KeyJ', mod(apple, { shift: true }))),
})
