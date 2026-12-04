// How this device sends its voice: open while the microphone hears you, or only while a push to
// talk key is held, and the keys bound to the voice actions. One setting for every account and P2P
// identity on the device, read by every call (hosted voice and calls, P2P rooms and calls).

import { isApple } from './format'
import {
  APP_ACTION_INFO,
  APP_ACTIONS,
  appDefaults,
  type AppAction,
  type Platform,
} from './keybinds'
import { desktopInfo, inShell } from './platform/desktop'
import { arr, bool, choice, int, obj, opt, str, tagged, type Infer } from './schema'
import { defineSetting, versioned } from './settings'

export const INPUT_MODES = ['activity', 'ptt'] as const
export type InputMode = (typeof INPUT_MODES)[number]

export const INPUT_MODE_CHOICES: readonly { value: InputMode; label: string }[] = [
  { value: 'activity', label: 'Voice activity' },
  { value: 'ptt', label: 'Push to talk' },
]

// How long the microphone stays open after the last push to talk key is let go.
export const RELEASE_DELAYS = [20, 100, 250, 500, 1000, 1500, 2000] as const
export type ReleaseDelay = (typeof RELEASE_DELAYS)[number]
export const DEFAULT_RELEASE: ReleaseDelay = 20

export const releaseLabel = (ms: ReleaseDelay) => (ms < 1000 ? `${ms} ms` : `${ms / 1000} s`)

export const VOICE_ACTIONS = [
  'talk',
  'mute',
  'toggleMute',
  'toggleDeafen',
  'toggleCamera',
  'disconnect',
] as const
export type VoiceAction = (typeof VOICE_ACTIONS)[number]

// Actions that last while their key is held; the others happen once per press.
export type HoldAction = Extract<VoiceAction, 'talk' | 'mute'>
export type PressAction = Exclude<VoiceAction, HoldAction>

export const isHold = (a: VoiceAction): a is HoldAction => a === 'talk' || a === 'mute'

export const VOICE_ACTION_LABELS: Record<VoiceAction, string> = {
  talk: 'Push to talk',
  mute: 'Push to mute',
  toggleMute: 'Toggle mute',
  toggleDeafen: 'Toggle deafen',
  toggleCamera: 'Toggle camera',
  disconnect: 'Disconnect',
}

// The actions a mode offers: push to talk in push to talk, push to mute in voice activity.
export const actionsFor = (mode: InputMode): readonly VoiceAction[] =>
  VOICE_ACTIONS.filter(a => (mode === 'ptt' ? a !== 'mute' : a !== 'talk'))

// Keys an action holds at most.
export const MAX_BINDS = 4

const bindSchema = tagged('kind', {
  key: obj({ code: str({ min: 1, max: 32 }), ctrl: bool, shift: bool, alt: bool, meta: bool }),
  mouse: obj({ button: int({ min: 0, max: 31 }) }),
  pad: obj({ button: int({ min: 0, max: 31 }) }),
})

// A key with the modifiers held with it (a modifier alone is a key of its own, side included),
// a mouse button, or a gamepad button.
export type Bind = Infer<typeof bindSchema>
export type KeyBind = Extract<Bind, { kind: 'key' }>

// Every action a key can be bound to: the voice actions and the app's own.
export const KEY_ACTIONS = [...VOICE_ACTIONS, ...APP_ACTIONS] as const
export type KeyAction = VoiceAction | AppAction

export type Binds = Readonly<Record<KeyAction, readonly Bind[]>>

const isVoice = (a: KeyAction): a is VoiceAction => (VOICE_ACTIONS as readonly string[]).includes(a)

// What an action is called on screen.
export const keyActionLabel = (a: KeyAction): string =>
  isVoice(a) ? VOICE_ACTION_LABELS[a] : APP_ACTION_INFO[a].label

// In voice activity, how loud the microphone must be to send: always (off), above a level
// that follows the room (auto), or above the level set by hand.
export const SENSITIVITY_MODES = ['off', 'auto', 'manual'] as const
export type SensitivityMode = (typeof SENSITIVITY_MODES)[number]

export const SENSITIVITY_CHOICES: readonly { value: SensitivityMode; label: string }[] = [
  { value: 'off', label: 'Off' },
  { value: 'auto', label: 'Automatic' },
  { value: 'manual', label: 'Manual' },
]

export interface Sensitivity {
  mode: SensitivityMode
  // The manual level, 0 (lets nearly everything through) to 100.
  level: number
}

export const DEFAULT_SENSITIVITY: Sensitivity = { mode: 'off', level: 50 }

// What cleans noise out of the microphone: the browser's own suppression, a model that runs on
// this device before the audio is sent, or nothing.
export const NOISE_MODELS = ['rnnoise', 'speex', 'gtcrn'] as const
export type NoiseModel = (typeof NOISE_MODELS)[number]
export const NOISE_KINDS = ['browser', ...NOISE_MODELS, 'off'] as const
export type NoiseChoice = (typeof NOISE_KINDS)[number]

export const NOISE_CHOICES: readonly { value: NoiseChoice; label: string }[] = [
  { value: 'browser', label: 'Browser' },
  { value: 'rnnoise', label: 'RNNoise' },
  { value: 'speex', label: 'Speex' },
  { value: 'gtcrn', label: 'GTCRN' },
  { value: 'off', label: 'Off' },
]

export const DEFAULT_NOISE: NoiseChoice = 'browser'

// The model a choice names, or null for the browser's suppression and for none.
export const noiseModel = (choice: NoiseChoice): NoiseModel | null =>
  choice === 'browser' || choice === 'off' ? null : choice

export interface VoiceInput {
  mode: InputMode
  release: ReleaseDelay
  // A short tone when the microphone opens and closes in push to talk.
  sounds: boolean
  direct: boolean
  binds: Binds
  sensitivity: Sensitivity
  noise: NoiseChoice
}

const modKey = (code: string, apple: boolean): KeyBind => ({
  kind: 'key',
  code,
  ctrl: !apple,
  shift: true,
  alt: false,
  meta: apple,
})

export const thisPlatform = (): Platform => ({
  apple: isApple(),
  desktop: inShell() && desktopInfo() !== null,
})

// Toggle mute is Ctrl+Shift+M and toggle deafen Ctrl+Shift+D (Cmd on Apple devices); the other
// voice actions start unbound. The app's actions take their keys from `appDefaults`.
export const defaultBinds = (platform: Platform = thisPlatform()): Binds => ({
  talk: [],
  mute: [],
  toggleMute: [modKey('KeyM', platform.apple)],
  toggleDeafen: [modKey('KeyD', platform.apple)],
  toggleCamera: [],
  disconnect: [],
  ...appDefaults(platform),
})

export const DEFAULT_VOICE_INPUT: VoiceInput = {
  mode: 'activity',
  release: DEFAULT_RELEASE,
  sounds: false,
  direct: false,
  binds: defaultBinds(),
  sensitivity: DEFAULT_SENSITIVITY,
  noise: DEFAULT_NOISE,
}

const bindList = opt(arr(bindSchema, { max: MAX_BINDS }))

// An action a stored setting does not name keeps its default keys.
const fillBinds = (saved: Partial<Record<KeyAction, readonly Bind[] | undefined>>): Binds => {
  const base = defaultBinds()
  return Object.fromEntries(KEY_ACTIONS.map(a => [a, saved[a] ?? base[a]])) as Binds
}

const storedBinds = obj(
  Object.fromEntries(KEY_ACTIONS.map(a => [a, bindList])) as Record<KeyAction, typeof bindList>
)

const stored = obj({
  mode: choice(...INPUT_MODES),
  release: int({ min: 0, max: 60_000 }),
  sounds: bool,
  direct: opt(bool),
  binds: storedBinds,
  sensitivity: opt(obj({ mode: choice(...SENSITIVITY_MODES), level: int({ min: 0, max: 100 }) })),
  noise: opt(choice(...NOISE_KINDS)),
}).map((r): VoiceInput => ({
  mode: r.mode,
  release: (RELEASE_DELAYS as readonly number[]).includes(r.release)
    ? (r.release as ReleaseDelay)
    : DEFAULT_RELEASE,
  sounds: r.sounds,
  direct: r.direct ?? false,
  binds: fillBinds(r.binds),
  sensitivity: r.sensitivity ?? DEFAULT_SENSITIVITY,
  noise: r.noise ?? DEFAULT_NOISE,
}))

export const VOICE_INPUT = defineSetting<VoiceInput>({
  scope: 'device',
  key: () => 'rchat_voice_input',
  ...versioned(
    1,
    stored,
    v => ({
      mode: v.mode,
      release: v.release,
      sounds: v.sounds,
      direct: v.direct,
      binds: v.binds,
      sensitivity: v.sensitivity,
      noise: v.noise,
    }),
    DEFAULT_VOICE_INPUT
  ),
})

export const withMode = (v: VoiceInput, mode: InputMode): VoiceInput => ({ ...v, mode })

// The action's keys with `bind` added (once; the oldest goes past `MAX_BINDS`), and taken off any
// other action that held it.
export const addBind = (v: VoiceInput, action: KeyAction, bind: Bind): VoiceInput => {
  const binds = Object.fromEntries(
    KEY_ACTIONS.map(a => {
      const rest = v.binds[a].filter(b => !sameBind(b, bind))
      return [a, a === action ? [...rest, bind].slice(-MAX_BINDS) : rest]
    })
  ) as Record<KeyAction, Bind[]>
  return { ...v, binds }
}

export const removeBind = (v: VoiceInput, action: KeyAction, bind: Bind): VoiceInput => ({
  ...v,
  binds: { ...v.binds, [action]: v.binds[action].filter(b => !sameBind(b, bind)) },
})

// The action's keys as they are by default, taken off any other action that held one of them.
export const resetBinds = (
  v: VoiceInput,
  action: KeyAction,
  platform: Platform = thisPlatform()
): VoiceInput =>
  defaultBinds(platform)[action].reduce<VoiceInput>((next, bind) => addBind(next, action, bind), {
    ...v,
    binds: { ...v.binds, [action]: [] },
  })

// The action that holds `bind`, if one does.
export const bindOwner = (v: VoiceInput, bind: Bind): KeyAction | null =>
  KEY_ACTIONS.find(a => v.binds[a].some(b => sameBind(b, bind))) ?? null

export const sameBinds = (a: readonly Bind[], b: readonly Bind[]) =>
  a.length === b.length && a.every(x => b.some(y => sameBind(x, y)))

export const sameBind = (a: Bind, b: Bind): boolean => {
  switch (a.kind) {
    case 'key':
      return (
        b.kind === 'key' &&
        a.code === b.code &&
        a.ctrl === b.ctrl &&
        a.shift === b.shift &&
        a.alt === b.alt &&
        a.meta === b.meta
      )
    case 'mouse':
    case 'pad':
      return b.kind === a.kind && a.button === b.button
  }
}

// Push to talk asks for a key before it can be used.
export const needsKey = (v: VoiceInput) => v.mode === 'ptt' && v.binds.talk.length === 0

type Modifier = 'ctrl' | 'shift' | 'alt' | 'meta'

const MODIFIER_CODES: Record<string, Modifier> = {
  ControlLeft: 'ctrl',
  ControlRight: 'ctrl',
  ShiftLeft: 'shift',
  ShiftRight: 'shift',
  AltLeft: 'alt',
  AltRight: 'alt',
  MetaLeft: 'meta',
  MetaRight: 'meta',
  OSLeft: 'meta',
  OSRight: 'meta',
}

export const modifierOf = (code: string): Modifier | null => MODIFIER_CODES[code] ?? null

export interface KeyPress {
  code: string
  // Held down long enough for the keyboard to send it again.
  repeat?: boolean
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
}

const held = (e: KeyPress): Record<Modifier, boolean> => ({
  ctrl: e.ctrlKey,
  shift: e.shiftKey,
  alt: e.altKey,
  meta: e.metaKey,
})

// The bind a press makes: the key with the other modifiers held (a modifier's own flag is not
// counted as held with it).
export const keyBind = (e: KeyPress): KeyBind => {
  const own = modifierOf(e.code)
  const mods = held(e)
  if (own) mods[own] = false
  return { kind: 'key', code: e.code, ...mods }
}

// Whether a key press starts `bind`.
export const pressStarts = (bind: Bind, e: KeyPress): boolean =>
  bind.kind === 'key' && sameBind(bind, keyBind(e))

// Whether a key let go ends a held `bind`: its key, or one of the modifiers it needs.
export const releaseEnds = (bind: Bind, code: string): boolean => {
  if (bind.kind !== 'key') return false
  if (bind.code === code) return true
  const mod = modifierOf(code)
  return mod !== null && bind[mod]
}

// Keys that type something into a text field: while one has the focus they stay typing, unless
// Ctrl, Alt or Cmd is held with them. Modifiers alone, function keys and mouse buttons always act.
const TYPING =
  /^(Key[A-Z]|Digit\d|Numpad\w+|Space|Enter|Backspace|Delete|Tab|Minus|Equal|BracketLeft|BracketRight|Backslash|Semicolon|Quote|Backquote|Comma|Period|Slash|IntlBackslash|IntlRo|IntlYen|Arrow\w+|Home|End|PageUp|PageDown)$/

export const typingKey = (bind: Bind) =>
  bind.kind === 'key' && !bind.ctrl && !bind.alt && !bind.meta && TYPING.test(bind.code)

const KEY_NAMES: Record<string, string> = {
  Space: 'Space',
  Backquote: '`',
  Minus: '-',
  Equal: '=',
  BracketLeft: '[',
  BracketRight: ']',
  Backslash: '\\',
  Semicolon: ';',
  Quote: "'",
  Comma: ',',
  Period: '.',
  Slash: '/',
  CapsLock: 'Caps Lock',
  ArrowUp: 'Up',
  ArrowDown: 'Down',
  ArrowLeft: 'Left',
  ArrowRight: 'Right',
}

const SIDES = /^(Control|Shift|Alt|Meta|OS)(Left|Right)$/

const keyName = (code: string, apple: boolean) => {
  const side = SIDES.exec(code)
  if (side) {
    const [, mod, at] = side
    const name =
      mod === 'Control'
        ? 'Ctrl'
        : mod === 'Alt'
          ? apple
            ? 'Option'
            : 'Alt'
          : mod === 'Shift'
            ? 'Shift'
            : apple
              ? 'Cmd'
              : 'Win'
    return `${at} ${name}`
  }
  return (
    KEY_NAMES[code] ??
    /^Key([A-Z])$/.exec(code)?.[1] ??
    /^Digit(\d)$/.exec(code)?.[1] ??
    /^Numpad(.+)$/.exec(code)?.map(n => `Numpad ${n}`)[1] ??
    code
  )
}

// What a bind is called on screen ("Ctrl+Shift+M", "Right Shift", "Mouse 4", "Gamepad 3").
export const bindLabel = (bind: Bind, apple = isApple()): string => {
  switch (bind.kind) {
    case 'key': {
      const mods = [
        bind.ctrl && 'Ctrl',
        bind.alt && (apple ? 'Option' : 'Alt'),
        bind.shift && 'Shift',
        bind.meta && (apple ? 'Cmd' : 'Win'),
      ].filter(Boolean)
      return [...mods, keyName(bind.code, apple)].join('+')
    }
    case 'mouse':
      return `Mouse ${bind.button + 1}`
    case 'pad':
      return `Gamepad ${bind.button + 1}`
  }
}

// Taking a new key: a key with what is held makes the bind; a modifier let go with no other key
// pressed makes that modifier the bind (with the other modifiers still held); Escape alone stops.
export interface Recording {
  // A key other than a modifier went down since the last bind.
  keyed: boolean
}

export const RECORDING: Recording = { keyed: false }

export type RecordStep =
  { kind: 'wait'; next: Recording } | { kind: 'bind'; bind: KeyBind } | { kind: 'cancel' }

export const recordKey = (r: Recording, type: 'down' | 'up', e: KeyPress): RecordStep => {
  const mod = modifierOf(e.code)
  if (type === 'down') {
    if (mod) return { kind: 'wait', next: r }
    if (e.code === 'Escape' && !e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey)
      return { kind: 'cancel' }
    return { kind: 'bind', bind: keyBind(e) }
  }
  if (mod && !r.keyed) return { kind: 'bind', bind: keyBind(e) }
  return { kind: 'wait', next: r }
}
