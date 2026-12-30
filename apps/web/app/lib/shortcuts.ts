// The keyboard shortcuts with fixed keys, listed under Settings > Information after the actions a
// person may bind again (`keybinds.ts`, the voice actions). A new fixed shortcut goes here first,
// and the test checks that no two of them share a key in the same place and that none takes a
// default key of a bindable action. The formatting keys come from `FORMATS`.

import { FORMATS, isApple, keysLabel } from './format'
import { sameBind, type Bind, type KeyBind } from './voice_input'

export interface Shortcut {
  // Keys as shown, "Mod" being Ctrl (Cmd on Apple devices).
  keys: string
  action: string
  // Where it works.
  where: 'anywhere' | 'composer' | 'messages' | 'focused' | 'selection' | 'mailbox'
  // The menu and palette actions it runs, which show its keys.
  acts?: readonly string[]
}

const both = (id: string) => [`message_${id}`]

export const SHORTCUTS: Shortcut[] = [
  { keys: 'Enter', action: 'Send the message', where: 'composer' },
  { keys: 'Shift+Enter', action: 'New line', where: 'composer' },
  { keys: 'Mod+Shift+Enter', action: 'Send later', where: 'composer' },
  { keys: 'Up', action: 'Edit your last message (empty composer)', where: 'composer' },
  ...FORMATS.flatMap(({ label, keys }): Shortcut[] =>
    keys === null ? [] : [{ keys, action: label, where: 'composer' }]
  ),
  { keys: 'Mod+F', action: 'Search messages', where: 'messages' },
  { keys: 'Mod+Enter', action: 'Accept the incoming call', where: 'anywhere' },
  { keys: 'Mod+Shift+Backspace', action: 'Decline the incoming call', where: 'anywhere' },
  { keys: 'Mod+=', action: 'Zoom in', where: 'anywhere' },
  { keys: 'Mod+-', action: 'Zoom out', where: 'anywhere' },
  { keys: 'Mod+0', action: 'Reset zoom', where: 'anywhere' },
  { keys: 'Escape', action: 'Mark the conversation as read, close a panel', where: 'anywhere' },
  {
    keys: 'Shift+Escape',
    action: 'Mark everything as read',
    where: 'anywhere',
    acts: ['mark_all_read'],
  },
  { keys: 'Shift+Click', action: 'Delete without confirming (trash icon)', where: 'messages' },
  { keys: 'Alt+Click', action: 'Mark unread from the message', where: 'messages' },
  { keys: 'Up / Down', action: 'Move to the message above or below', where: 'focused' },
  { keys: 'Home / End', action: 'Move to the first or last message shown', where: 'focused' },
  { keys: 'PageUp / PageDown', action: 'Move a page of messages', where: 'focused' },
  { keys: 'R', action: 'Reply', where: 'focused', acts: both('reply') },
  { keys: 'E', action: 'Edit your message', where: 'focused', acts: both('edit') },
  {
    keys: 'F',
    action: 'Forward',
    where: 'focused',
    acts: ['message_forward', 'p2p_message_forward'],
  },
  { keys: 'T', action: 'Open or start the thread', where: 'focused', acts: both('thread') },
  {
    keys: 'P',
    action: 'Pin or unpin',
    where: 'focused',
    acts: [...both('pin'), ...both('unpin')],
  },
  { keys: '+', action: 'Add a reaction', where: 'focused' },
  {
    keys: 'Backspace',
    action: 'Delete (with Shift, without confirming)',
    where: 'focused',
    acts: both('delete'),
  },
  { keys: 'Mod+C', action: 'Copy the text', where: 'focused', acts: both('copy_text') },
  {
    keys: 'Alt+Enter',
    action: 'Mark unread from the message',
    where: 'focused',
    acts: both('mark_unread'),
  },
  { keys: 'Enter', action: "Open the message's menu", where: 'focused' },
  { keys: 'Escape', action: 'Go back to the message box', where: 'focused' },
  {
    keys: 'Mod+Shift+S',
    action: 'Select messages (on again to stop)',
    where: 'anywhere',
    acts: ['select'],
  },
  { keys: 'Mod+Click', action: 'Select or unselect a message', where: 'messages' },
  {
    keys: 'Click, then Shift+Click',
    action: 'Select a range of messages',
    where: 'messages',
  },
  { keys: 'Shift+Click', action: 'Select a range of messages', where: 'selection' },
  { keys: 'Mod+A', action: 'Select all messages here', where: 'selection' },
  { keys: 'Escape', action: 'Stop selecting', where: 'selection' },
  { keys: 'J / K', action: 'Next or previous row', where: 'mailbox' },
  { keys: 'Space / Mod+Click', action: 'Toggle a row', where: 'mailbox' },
  { keys: 'Shift+Click / Shift+Up / Shift+Down', action: 'Select a range', where: 'mailbox' },
  { keys: 'Mod+A', action: 'Select shown rows', where: 'mailbox' },
  { keys: 'Escape / Mod+Shift+A', action: 'Clear selection', where: 'mailbox' },
  { keys: 'Shift+F10', action: 'Open row actions', where: 'mailbox' },
  { keys: 'E', action: 'Archive or return to inbox', where: 'mailbox' },
  { keys: 'Delete', action: 'Move to trash', where: 'mailbox' },
  { keys: 'R', action: 'Mark as read', where: 'mailbox' },
  { keys: 'V', action: 'Move notifications to a folder', where: 'mailbox' },
  { keys: 'S', action: 'Star or unstar notifications', where: 'mailbox' },
  { keys: 'P', action: 'Pin or unpin letters', where: 'mailbox' },
  { keys: 'M', action: 'Mute or unmute letters', where: 'mailbox' },
]

export { isApple }

const KEY_CODES: Record<string, string> = {
  Up: 'ArrowUp',
  Down: 'ArrowDown',
  Left: 'ArrowLeft',
  Right: 'ArrowRight',
  '=': 'Equal',
  '-': 'Minus',
  '/': 'Slash',
  '[': 'BracketLeft',
  ']': 'BracketRight',
  '+': 'Equal',
}

// The keys of a shortcut as binds, for comparing with what a person binds: each of its
// alternatives ("Up / Down") that is a key, Mod being Ctrl (Cmd on Apple devices). Mouse clicks
// are left out.
export const shortcutBinds = (keys: string, apple = isApple()): KeyBind[] =>
  keys.split(' / ').flatMap(one => {
    const parts = one.split('+').filter(Boolean)
    const plus = one === '+' || one.endsWith('++')
    const name = plus ? '+' : parts.at(-1)
    if (!name || /Click/.test(one)) return []
    const mods = plus ? parts : parts.slice(0, -1)
    const code =
      KEY_CODES[name] ??
      (/^[A-Z]$/.test(name) ? `Key${name}` : /^\d$/.test(name) ? `Digit${name}` : name)
    return [
      {
        kind: 'key',
        code,
        ctrl: mods.includes('Ctrl') || (mods.includes('Mod') && !apple),
        shift: mods.includes('Shift') || name === '+',
        alt: mods.includes('Alt'),
        meta: mods.includes('Mod') && apple,
      },
    ]
  })

// The fixed shortcut that uses `bind`, if one does.
export const shortcutOf = (bind: Bind, apple = isApple()): Shortcut | null =>
  SHORTCUTS.find(sc => shortcutBinds(sc.keys, apple).some(b => sameBind(b, bind))) ?? null

export const shortcutLabel = (keys: string, apple = isApple()) => keysLabel(keys, apple)

// Places that take their keys before the rest of the app: selection mode replaces what plain
// clicks and Escape do in the message list, and a message with the keyboard focus takes its keys
// itself.
const OWN_PLACES: readonly Shortcut['where'][] = ['selection', 'focused', 'mailbox']

// Shortcuts that share keys in the same place (`anywhere` counts everywhere but in the places
// that take their keys first).
export const conflicts = (list: Shortcut[] = SHORTCUTS) =>
  list.filter((a, i) =>
    list.some(
      (b, j) =>
        j !== i &&
        a.keys === b.keys &&
        (a.where === b.where ||
          (a.where === 'anywhere' && !OWN_PLACES.includes(b.where)) ||
          (b.where === 'anywhere' && !OWN_PLACES.includes(a.where)))
    )
  )

// Ctrl/Cmd+Shift+S, the selection mode toggle.
export const selectKey = (
  e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>
) => (e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 's'

// Ctrl/Cmd+A.
export const allKey = (
  e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>
) => (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'a'

// Ctrl/Cmd+Enter, which accepts an incoming call.
export const answerKey = (
  e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'isComposing'>
) => (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && !e.isComposing && e.key === 'Enter'

// Ctrl/Cmd+Shift+Backspace, which declines an incoming call.
export const declineKey = (
  e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>
) => (e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key === 'Backspace'
