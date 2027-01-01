import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { MicGate } from '../mic_gate'
import { runCallAction } from '../voice_actions'
import { voiceKey, voicePad, padButtons, typesText } from '../voice_keys'
import { own } from './helpers/fixture'
import {
  DEFAULT_VOICE_INPUT,
  RECORDING,
  VOICE_INPUT,
  actionsFor,
  addBind,
  defaultBinds,
  bindLabel,
  keyBind,
  needsKey,
  pressStarts,
  recordKey,
  releaseEnds,
  removeBind,
  typingKey,
  withMode,
  type KeyPress,
  type VoiceInput,
  noiseModel,
} from '../voice_input'

const press = (code: string, mods: Partial<Omit<KeyPress, 'code'>> = {}): KeyPress => ({
  code,
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  metaKey: false,
  ...mods,
})

const ptt = (release: VoiceInput['release'] = 20): VoiceInput => ({
  ...DEFAULT_VOICE_INPUT,
  mode: 'ptt',
  release,
})

describe('the mic gate', () => {
  test('voice activity keeps it open', () => {
    const gate = new MicGate(new ManualTime())
    expect(gate.open()).toBe(true)
    gate.press('talk', 'a')
    gate.release('talk', 'a')
    expect(gate.open()).toBe(true)
  })

  test('push to talk opens while a key is held and closes after the release delay', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure(ptt(250))
    expect(gate.open()).toBe(false)
    gate.press('talk', 'Space')
    expect(gate.open()).toBe(true)
    gate.release('talk', 'Space')
    time.advance(249)
    gate.configure(ptt(250))
    expect(gate.open()).toBe(true)
    time.advance(1)
    expect(gate.open()).toBe(false)
  })

  test('several keys hold it until the last one is let go', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure(ptt())
    gate.press('talk', 'a')
    gate.press('talk', 'b')
    gate.release('talk', 'a')
    time.advance(1000)
    expect(gate.open()).toBe(true)
    gate.release('talk', 'b')
    time.advance(20)
    expect(gate.open()).toBe(false)
  })

  test('pressing again during the release delay keeps it open', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure(ptt(100))
    gate.press('talk', 'a')
    gate.release('talk', 'a')
    time.advance(50)
    gate.press('talk', 'a')
    time.advance(500)
    expect(gate.open()).toBe(true)
  })

  test('losing the focus closes it at once', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure(ptt(2000))
    gate.press('talk', 'a')
    gate.releaseAll()
    expect(gate.open()).toBe(false)
    expect(time.pending).toBe(0)
  })

  test('a repeated key press tells nobody twice', () => {
    const gate = new MicGate(new ManualTime())
    gate.configure(ptt())
    let told = 0
    gate.subscribe(() => (told += 1))
    gate.press('talk', 'a')
    gate.press('talk', 'a')
    expect(told).toBe(1)
  })
})

describe('voice input settings', () => {
  test('a saved setting reads back, and anything else reads as the default', () => {
    const v = addBind(ptt(500), 'talk', keyBind(press('KeyV')))
    expect(VOICE_INPUT.decode(VOICE_INPUT.encode(v))).toEqual(v)
    expect(VOICE_INPUT.decode(null)).toEqual(DEFAULT_VOICE_INPUT)
    expect(VOICE_INPUT.decode('{bad')).toEqual(DEFAULT_VOICE_INPUT)
    expect(VOICE_INPUT.decode('{"v":2}')).toEqual(DEFAULT_VOICE_INPUT)
    const odd = JSON.parse(VOICE_INPUT.encode(v)!) as Record<string, unknown>
    expect(VOICE_INPUT.decode(JSON.stringify({ ...odd, release: 333 })).release).toBe(20)
  })

  test('the sensitivity choice is kept, and a setting saved without one has it off', () => {
    const set = { ...DEFAULT_VOICE_INPUT, sensitivity: { mode: 'manual' as const, level: 72 } }
    expect(VOICE_INPUT.decode(VOICE_INPUT.encode(set)).sensitivity).toEqual({
      mode: 'manual',
      level: 72,
    })
    const { sensitivity: _dropped, ...older } = JSON.parse(VOICE_INPUT.encode(set)!) as Record<
      string,
      unknown
    >
    expect(VOICE_INPUT.decode(JSON.stringify(older)).sensitivity).toEqual({
      mode: 'off',
      level: 50,
    })
    const odd = { ...older, sensitivity: { mode: 'loud', level: 500 } }
    expect(VOICE_INPUT.decode(JSON.stringify(odd))).toEqual(DEFAULT_VOICE_INPUT)
  })

  test('the noise suppression choice is kept, and a setting saved without one uses the browser', () => {
    const set = { ...DEFAULT_VOICE_INPUT, noise: 'rnnoise' as const }
    expect(VOICE_INPUT.decode(VOICE_INPUT.encode(set)).noise).toBe('rnnoise')
    const { noise: _dropped, ...older } = JSON.parse(VOICE_INPUT.encode(set)!) as Record<
      string,
      unknown
    >
    expect(VOICE_INPUT.decode(JSON.stringify(older)).noise).toBe('browser')
    expect(VOICE_INPUT.decode(JSON.stringify({ ...older, noise: 'krisp' }))).toEqual(
      DEFAULT_VOICE_INPUT
    )
    expect([noiseModel('browser'), noiseModel('off'), noiseModel('gtcrn')]).toEqual([
      null,
      null,
      'gtcrn',
    ])
  })

  test('push to talk needs a key', () => {
    expect(needsKey(withMode(DEFAULT_VOICE_INPUT, 'ptt'))).toBe(true)
    expect(needsKey(addBind(ptt(), 'talk', keyBind(press('KeyV'))))).toBe(false)
    expect(needsKey(DEFAULT_VOICE_INPUT)).toBe(false)
  })

  test('a key is bound once, at most four times per action, and can be taken off', () => {
    const v = ['KeyA', 'KeyB', 'KeyC', 'KeyD', 'KeyE', 'KeyA'].reduce(
      (acc, code) => addBind(acc, 'talk', keyBind(press(code))),
      ptt()
    )
    expect(v.binds.talk.map(b => bindLabel(b, false))).toEqual(['C', 'D', 'E', 'A'])
    expect(removeBind(v, 'talk', keyBind(press('KeyD'))).binds.talk).toHaveLength(3)
  })
})

describe('keys', () => {
  test('a combination starts on its key with its modifiers and ends on either', () => {
    const bind = keyBind(press('KeyM', { ctrlKey: true, shiftKey: true }))
    expect(pressStarts(bind, press('KeyM', { ctrlKey: true, shiftKey: true }))).toBe(true)
    expect(pressStarts(bind, press('KeyM', { ctrlKey: true }))).toBe(false)
    expect(releaseEnds(bind, 'KeyM')).toBe(true)
    expect(releaseEnds(bind, 'ShiftRight')).toBe(true)
    expect(releaseEnds(bind, 'AltLeft')).toBe(false)
  })

  test('a modifier alone keeps its side', () => {
    const bind = keyBind(press('ShiftRight', { shiftKey: true }))
    expect(bind).toEqual({
      kind: 'key',
      code: 'ShiftRight',
      ctrl: false,
      shift: false,
      alt: false,
      meta: false,
    })
    expect(pressStarts(bind, press('ShiftRight', { shiftKey: true }))).toBe(true)
    expect(pressStarts(bind, press('ShiftLeft', { shiftKey: true }))).toBe(false)
    expect(bindLabel(bind, false)).toBe('Right Shift')
  })

  test('labels', () => {
    expect(bindLabel(keyBind(press('KeyM', { ctrlKey: true, shiftKey: true })), false)).toBe(
      'Ctrl+Shift+M'
    )
    expect(bindLabel(keyBind(press('AltLeft', { altKey: true })), true)).toBe('Left Option')
    expect(bindLabel(keyBind(press('Backquote')), false)).toBe('`')
    expect(bindLabel({ kind: 'mouse', button: 3 })).toBe('Mouse 4')
    expect(bindLabel({ kind: 'pad', button: 0 })).toBe('Gamepad 1')
  })

  test('typing keys stay typing in a text field; modifiers and function keys act', () => {
    expect(typingKey(keyBind(press('KeyV')))).toBe(true)
    expect(typingKey(keyBind(press('Space', { shiftKey: true })))).toBe(true)
    expect(typingKey(keyBind(press('KeyV', { ctrlKey: true })))).toBe(false)
    expect(typingKey(keyBind(press('ControlLeft', { ctrlKey: true })))).toBe(false)
    expect(typingKey(keyBind(press('F13')))).toBe(false)
    expect(typingKey({ kind: 'mouse', button: 4 })).toBe(false)
  })
})

describe('taking a key', () => {
  test('a key with what is held', () => {
    const down = recordKey(RECORDING, 'down', press('ShiftLeft', { shiftKey: true }))
    expect(down.kind).toBe('wait')
    const step = recordKey(RECORDING, 'down', press('KeyT', { shiftKey: true }))
    expect(step).toEqual({ kind: 'bind', bind: keyBind(press('KeyT', { shiftKey: true })) })
  })

  test('a modifier let go alone', () => {
    const step = recordKey(RECORDING, 'up', press('ControlRight', { shiftKey: true }))
    expect(step.kind === 'bind' && bindLabel(step.bind, false)).toBe('Shift+Right Ctrl')
  })

  test('Escape stops, unless held with a modifier', () => {
    expect(recordKey(RECORDING, 'down', press('Escape')).kind).toBe('cancel')
    expect(recordKey(RECORDING, 'down', press('Escape', { ctrlKey: true })).kind).toBe('bind')
  })
})

describe('voice keybinds', () => {
  const activity = (): MicGate => {
    const gate = new MicGate(new ManualTime())
    gate.configure(addBind(DEFAULT_VOICE_INPUT, 'mute', keyBind(press('F13'))))
    return gate
  }

  test('toggle mute and deafen start on Ctrl+Shift+M and D, Cmd on Apple devices', () => {
    const pc = { apple: false, desktop: false }
    const mac = { apple: true, desktop: false }
    expect(defaultBinds(pc).toggleMute.map(b => bindLabel(b, false))).toEqual(['Ctrl+Shift+M'])
    expect(defaultBinds(mac).toggleDeafen.map(b => bindLabel(b, true))).toEqual(['Shift+Cmd+D'])
    expect(defaultBinds(pc).talk).toEqual([])
  })

  test("a setting saved before an action existed keeps that action's default keys", () => {
    const raw = JSON.stringify({
      v: 1,
      mode: 'ptt',
      release: 20,
      sounds: false,
      binds: { talk: [] },
    })
    const read = VOICE_INPUT.decode(raw)
    expect(read.binds.toggleMute).toEqual(DEFAULT_VOICE_INPUT.binds.toggleMute)
    const cleared = removeBind(read, 'toggleMute', read.binds.toggleMute[0])
    expect(VOICE_INPUT.decode(VOICE_INPUT.encode(cleared)).binds.toggleMute).toEqual([])
  })

  test('each mode offers its own hold action', () => {
    expect(actionsFor('ptt')).not.toContain('mute')
    expect(actionsFor('activity')).not.toContain('talk')
  })

  test('push to mute closes the gate while held, in voice activity', () => {
    const gate = activity()
    voiceKey(gate, 'down', press('F13'), false, () => {})
    expect(gate.open()).toBe(false)
    voiceKey(gate, 'up', press('F13'), false, () => {})
    expect(gate.open()).toBe(true)
  })

  test('reloading the same settings keeps push to mute held until key up', () => {
    const gate = activity()
    const input = gate.settings()
    const states: boolean[] = []
    gate.subscribe(() => states.push(gate.open()))
    voiceKey(gate, 'down', press('F13'), false, () => {})
    gate.configure(VOICE_INPUT.decode(VOICE_INPUT.encode(input)))
    expect(gate.open()).toBe(false)
    expect(gate.settings()).toBe(input)
    voiceKey(gate, 'up', press('F13'), false, () => {})
    expect(states).toEqual([false, true])
  })

  test('a press action runs once per press, only in a call', () => {
    const gate = activity()
    const ran: string[] = []
    const act = (a: string) => void ran.push(a)
    const m = press('KeyM', { ctrlKey: true, shiftKey: true })
    const bind = gate.settings().binds.toggleMute[0]
    if (bind.kind === 'key' && bind.meta) m.metaKey = true
    if (bind.kind === 'key' && bind.meta) m.ctrlKey = false
    expect(voiceKey(gate, 'down', m, false, act)).toBe(true)
    expect(voiceKey(gate, 'down', { ...m, repeat: true }, false, act)).toBe(true)
    expect(ran).toEqual(['toggleMute'])
    expect(voiceKey(gate, 'down', m, false, null)).toBe(false)
  })

  test('date and time fields keep digits bound to call actions', () => {
    class Input extends EventTarget {
      type = 'text'
    }
    const constructors = {
      HTMLElement: EventTarget,
      HTMLInputElement: Input,
      HTMLTextAreaElement: class extends EventTarget {},
    }
    for (const [name, value] of Object.entries(constructors)) {
      own(Object.getOwnPropertyDescriptor(globalThis, name), previous => {
        if (previous) Object.defineProperty(globalThis, name, previous)
        else Reflect.deleteProperty(globalThis, name)
      })
      Object.defineProperty(globalThis, name, { value, configurable: true })
    }
    const field = new Input()
    const gate = activity()
    const digit = press('Digit2')
    gate.configure(addBind(gate.settings(), 'toggleMute', keyBind(digit)))
    const ran: string[] = []
    const down = () => voiceKey(gate, 'down', digit, typesText(field), action => ran.push(action))
    for (const type of ['date', 'time', 'datetime-local', 'month', 'week']) {
      field.type = type
      expect(down()).toBe(false)
    }
    field.type = 'checkbox'
    expect(down()).toBe(true)
    expect(ran).toEqual(['toggleMute'])
  })

  test('gamepad buttons hold and press', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    gate.configure(addBind(ptt(), 'talk', { kind: 'pad', button: 2 }))
    voicePad(gate, 2, true, () => {})
    expect(gate.open()).toBe(true)
    voicePad(gate, 2, false, () => {})
    time.advance(20)
    expect(gate.open()).toBe(false)
    const pad = { buttons: [{ pressed: false }, { pressed: true }] } as unknown as Gamepad
    expect([...padButtons([null, pad])]).toEqual([1])
  })

  test('only a fresh in-call press can hold a microphone key', () => {
    const gate = new MicGate(new ManualTime())
    const key = press('KeyV')
    const pad = { kind: 'pad', button: 2 } as const
    gate.configure(addBind(addBind(ptt(), 'talk', keyBind(key)), 'talk', pad))
    expect(voiceKey(gate, 'down', key, false, null)).toBe(false)
    voicePad(gate, pad.button, true, null)
    expect(gate.open()).toBe(false)

    const run = () => {}
    voiceKey(gate, 'down', { ...key, repeat: true }, false, run)
    expect(gate.open()).toBe(false)
    voiceKey(gate, 'down', key, false, run)
    expect(gate.open()).toBe(true)
  })

  test('assigning a held key releases the microphone and keeps the key out of the call', () => {
    const gate = new MicGate(new ManualTime())
    const key = press('KeyV')
    const bind = keyBind(key)
    const ran: string[] = []
    const run = (action: string) => void ran.push(action)
    gate.configure(addBind(ptt(), 'talk', bind))
    voiceKey(gate, 'down', key, false, run)
    gate.setRecording(true)
    expect(gate.open()).toBe(false)
    expect(voiceKey(gate, 'down', key, false, run)).toBe(false)
    expect(gate.open()).toBe(false)
    gate.configure(addBind(gate.settings(), 'toggleCamera', bind))
    expect(voiceKey(gate, 'down', key, false, run)).toBe(false)
    gate.setRecording(false)
    voiceKey(gate, 'down', { ...key, repeat: true }, false, run)
    voiceKey(gate, 'up', key, false, run)
    expect(gate.open()).toBe(false)
    expect(ran).toEqual([])
    voiceKey(gate, 'down', key, false, run)
    expect(ran).toEqual(['toggleCamera'])
  })

  test('replacing a binding cancels its hold and its release delay', () => {
    const time = new ManualTime()
    const gate = new MicGate(time)
    const bind = keyBind(press('KeyV'))
    const bound = addBind(ptt(2000), 'talk', bind)
    const removed = removeBind(bound, 'talk', bind)
    const run = () => {}
    gate.configure(bound)
    voiceKey(gate, 'down', press('KeyV'), false, run)
    gate.configure(removed)
    expect(gate.open()).toBe(false)
    gate.configure(bound)
    voiceKey(gate, 'down', press('KeyV'), false, run)
    voiceKey(gate, 'up', press('KeyV'), false, run)
    expect(time.pending).toBe(1)
    gate.configure(removed)
    expect(time.pending).toBe(0)
    expect(gate.open()).toBe(false)
  })

  test('the call does what a press asks', () => {
    const done: string[] = []
    const c = {
      toggleMute: () => void done.push('mute'),
      toggleDeafen: () => void done.push('deafen'),
      toggleCamera: async () => void done.push('camera'),
      leave: () => void done.push('leave'),
    }
    for (const a of ['toggleMute', 'toggleDeafen', 'toggleCamera', 'disconnect'] as const)
      runCallAction(c, a)
    expect(done).toEqual(['mute', 'deafen', 'camera', 'leave'])
  })
})
