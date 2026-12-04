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
  'palette',
  'shortcuts',
  'accounts',
] as const
export type AppAction = (typeof APP_ACTIONS)[number]

export type AppSection = 'navigation' | 'accounts' | 'app'

export interface AppActionInfo {
  label: string
  section: AppSection
  // It works while a dialog is open.
  inDialogs: boolean
}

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
  palette: { label: 'Open the command palette', section: 'app', inDialogs: true },
  shortcuts: { label: 'Show the keyboard shortcuts', section: 'app', inDialogs: false },
  accounts: { label: 'Switch account', section: 'accounts', inDialogs: true },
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

export const appDefaults = ({ apple }: Platform): Record<AppAction, Bind[]> => ({
  channelUp: [key('ArrowUp', { alt: true })],
  channelDown: [key('ArrowDown', { alt: true })],
  unreadUp: [key('ArrowUp', { alt: true, shift: true })],
  unreadDown: [key('ArrowDown', { alt: true, shift: true })],
  mentionUp: [key('ArrowUp', mod(apple, { alt: true, shift: true }))],
  mentionDown: [key('ArrowDown', mod(apple, { alt: true, shift: true }))],
  serverUp: [key('ArrowUp', mod(apple, { alt: true }))],
  serverDown: [key('ArrowDown', mod(apple, { alt: true }))],
  palette: [key('KeyK', mod(apple))],
  shortcuts: [key('Slash', mod(apple))],
  accounts: [key('KeyL', mod(apple, { shift: true }))],
})
