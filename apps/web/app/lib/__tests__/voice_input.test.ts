import { describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { MicGate } from '../mic_gate'
import {
  DEFAULT_VOICE_INPUT,
  RECORDING,
  VOICE_INPUT,
  addBind,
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
