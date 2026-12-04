import { describe, expect, test } from 'bun:test'
import { APP_ACTIONS, appDefaults } from '../keybinds'
import { appActionOf, keyActionRun, onKeyAction } from '../key_actions'
import { keyHintOf } from '../key_hints'
import { SHORTCUTS, shortcutBinds, shortcutOf } from '../shortcuts'
import {
  DEFAULT_VOICE_INPUT,
  KEY_ACTIONS,
  VOICE_INPUT,
  addBind,
  bindLabel,
  bindOwner,
  defaultBinds,
  keyActionLabel,
  resetBinds,
  sameBind,
  type Bind,
  type KeyBind,
} from '../voice_input'

const PLATFORMS = [
  { apple: false, desktop: false },
  { apple: true, desktop: false },
  { apple: false, desktop: true },
  { apple: true, desktop: true },
]

const key = (
  code: string,
  mods: Partial<Record<'ctrl' | 'shift' | 'alt' | 'meta', boolean>> = {}
) =>
  ({
    kind: 'key',
    code,
    ctrl: mods.ctrl ?? false,
    shift: mods.shift ?? false,
    alt: mods.alt ?? false,
    meta: mods.meta ?? false,
  }) satisfies KeyBind

const pressOf = (bind: KeyBind) => ({
  code: bind.code,
  ctrlKey: bind.ctrl,
  shiftKey: bind.shift,
  altKey: bind.alt,
  metaKey: bind.meta,
})

describe('the table of bindable actions', () => {
  test('no two actions share a default key, and none takes a fixed shortcut', () => {
    for (const platform of PLATFORMS) {
      const binds = defaultBinds(platform)
      const all = KEY_ACTIONS.flatMap(a => binds[a].map(bind => ({ a, bind })))
      for (const { a, bind } of all) {
        expect(all.filter(o => sameBind(o.bind, bind)).map(o => o.a)).toEqual([a])
        expect(shortcutOf(bind, platform.apple)?.action ?? null).toBeNull()
      }
    }
  })

  test('every action has a name and its default keys', () => {
    for (const a of KEY_ACTIONS) expect(keyActionLabel(a).length).toBeGreaterThan(0)
    const pc = appDefaults({ apple: false, desktop: false })
    expect(pc.palette.map(b => bindLabel(b, false))).toEqual(['Ctrl+K'])
    expect(pc.shortcuts.map(b => bindLabel(b, false))).toEqual(['Ctrl+/'])
    expect(pc.accounts.map(b => bindLabel(b, false))).toEqual(['Ctrl+Shift+L'])
    expect(
      appDefaults({ apple: true, desktop: false }).palette.map(b => bindLabel(b, true))
    ).toEqual(['Cmd+K'])
  })

  test('the rail number keys are bound in the desktop app only, Mod+1 home and Mod+2 to 9 the rail', () => {
    const web = appDefaults({ apple: false, desktop: false })
    const app = appDefaults({ apple: false, desktop: true })
    const mac = appDefaults({ apple: true, desktop: true })
    expect(web.railHome).toEqual([])
    expect(web.rail8).toEqual([])
    expect(app.railHome.map(b => bindLabel(b, false))).toEqual(['Ctrl+1'])
    expect(app.rail1.map(b => bindLabel(b, false))).toEqual(['Ctrl+2'])
    expect(app.rail8.map(b => bindLabel(b, false))).toEqual(['Ctrl+9'])
    expect(mac.rail1.map(b => bindLabel(b, true))).toEqual(['Cmd+2'])
  })

  test('the account keys: by place, next and previous everywhere but in a browser on an Apple device, last and ping in the desktop app', () => {
    const label = (b: Bind) => bindLabel(b, false)
    const web = appDefaults({ apple: false, desktop: false })
    const macWeb = appDefaults({ apple: true, desktop: false })
    const app = appDefaults({ apple: false, desktop: true })
    expect(web.account1.map(label)).toEqual(['Ctrl+Shift+1'])
    expect(web.account9.map(label)).toEqual(['Ctrl+Shift+9'])
    expect(macWeb.account2.map(b => bindLabel(b, true))).toEqual(['Option+Cmd+2'])
    expect(web.accountNext.map(label)).toEqual(['Ctrl+Shift+]'])
    expect(macWeb.accountNext).toEqual([])
    expect(web.accountLast).toEqual([])
    expect(web.accountPing).toEqual([])
    expect(app.accountLast.map(label)).toEqual(['Ctrl+J'])
    expect(app.accountPing.map(label)).toEqual(['Ctrl+Shift+J'])
  })

  test('a setting saved before the app actions existed keeps their defaults, and a changed key survives', () => {
    const old = VOICE_INPUT.decode(
      JSON.stringify({ v: 1, mode: 'activity', release: 20, sounds: false, binds: { talk: [] } })
    )
    for (const a of APP_ACTIONS) expect(old.binds[a]).toEqual(DEFAULT_VOICE_INPUT.binds[a])
    const moved = addBind(old, 'channelDown', key('KeyJ', { alt: true }))
    const back = VOICE_INPUT.decode(VOICE_INPUT.encode(moved))
    expect(back.binds.channelDown.map(b => bindLabel(b, false))).toContain('Alt+J')
  })

  test('a key belongs to one action, voice or app, and Reset brings back the defaults', () => {
    const ctrlM = key('KeyM', { ctrl: true, shift: true })
    const pc = { ...DEFAULT_VOICE_INPUT, binds: defaultBinds({ apple: false, desktop: false }) }
    expect(bindOwner(pc, ctrlM)).toBe('toggleMute')
    const moved = addBind(pc, 'palette', ctrlM)
    expect(bindOwner(moved, ctrlM)).toBe('palette')
    expect(moved.binds.toggleMute).toEqual([])
    const reset = resetBinds(moved, 'palette', { apple: false, desktop: false })
    expect(reset.binds.palette.map(b => bindLabel(b, false))).toEqual(['Ctrl+K'])
    expect(bindOwner(reset, ctrlM)).toBeNull()
  })
})

describe('a key press', () => {
  const binds = defaultBinds({ apple: false, desktop: false })

  test('asks for the action that holds its key', () => {
    expect(appActionOf(binds, pressOf(key('KeyK', { ctrl: true })), false)).toBe('palette')
    expect(appActionOf(binds, pressOf(key('KeyK', { ctrl: true, shift: true })), false)).toBeNull()
  })

  test('a key that types stays typing in a text field, a key with Ctrl or Alt acts there', () => {
    const plain = addBind({ ...DEFAULT_VOICE_INPUT, binds }, 'channelDown', key('KeyJ')).binds
    expect(appActionOf(plain, pressOf(key('KeyJ')), false)).toBe('channelDown')
    expect(appActionOf(plain, pressOf(key('KeyJ')), true)).toBeNull()
    expect(appActionOf(plain, pressOf(key('ArrowDown', { alt: true })), true)).toBe('channelDown')
  })

  test('runs what the screen registered last, and what was before once that goes', () => {
    const ran: string[] = []
    const first = onKeyAction('serverDown', () => void ran.push('first'))
    const second = onKeyAction('serverDown', () => void ran.push('second'))
    keyActionRun('serverDown')?.()
    second()
    keyActionRun('serverDown')?.()
    first()
    expect(keyActionRun('serverDown')).toBeNull()
    expect(ran).toEqual(['second', 'first'])
  })
})

describe('the fixed shortcuts as keys', () => {
  test('each alternative that is a key becomes one, Mod by platform', () => {
    const label = (b: Bind) => bindLabel(b, false)
    expect(shortcutBinds('Mod+Shift+K', false).map(label)).toEqual(['Ctrl+Shift+K'])
    expect(shortcutBinds('Mod+Shift+K', true).map(b => bindLabel(b, true))).toEqual(['Shift+Cmd+K'])
    expect(shortcutBinds('Up / Down', false).map(label)).toEqual(['Up', 'Down'])
    expect(shortcutBinds('Mod+=', false).map(label)).toEqual(['Ctrl+='])
    expect(shortcutBinds('+', false).map(label)).toEqual(['Shift+='])
    expect(shortcutBinds('Shift+Click', false)).toEqual([])
  })

  test('a fixed shortcut is found by its key', () => {
    expect(shortcutOf(key('KeyB', { ctrl: true }), false)?.action).toBe('Bold')
    expect(shortcutOf(key('KeyQ', { ctrl: true, alt: true }), false)).toBeNull()
    expect(SHORTCUTS.every(sc => sc.keys.length > 0)).toBe(true)
  })
})

describe('the key shown beside a menu or palette action', () => {
  test('a bound key shows as it is bound now, a fixed one as it is, hosted and P2P alike', () => {
    const pc = { ...DEFAULT_VOICE_INPUT, binds: defaultBinds({ apple: false, desktop: false }) }
    expect(keyHintOf('switch_account', pc.binds)).toBe(bindLabel(pc.binds.accounts[0]))
    const moved = addBind(pc, 'accounts', key('KeyU', { alt: true }))
    expect(keyHintOf('switch_account', moved.binds)).toBe(bindLabel(pc.binds.accounts[0]))
    const only = { ...moved.binds, accounts: [key('KeyU', { alt: true })] }
    expect(keyHintOf('switch_account', only)).toBe(bindLabel(key('KeyU', { alt: true })))
    expect(keyHintOf('switch_account', { ...only, accounts: [] })).toBeUndefined()
    expect(keyHintOf('message_reply', pc.binds)).toBe('R')
    expect(keyHintOf('p2p_message_reply', pc.binds)).toBe('R')
    expect(keyHintOf('p2p_message_unpin', pc.binds)).toBe('P')
    expect(keyHintOf('message_copy_link', pc.binds)).toBeUndefined()
  })
})
