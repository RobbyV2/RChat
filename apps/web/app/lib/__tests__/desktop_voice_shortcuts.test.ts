import { expect, test } from 'bun:test'
import { ManualTime, flush } from '../clock'
import { MicGate } from '../mic_gate'
import { DesktopVoiceShortcuts } from '../platform/voice_shortcuts'
import {
  DEFAULT_VOICE_INPUT,
  VOICE_INPUT,
  addBind,
  type KeyBind,
  type VoiceAction,
} from '../voice_input'

const key = (code: string): KeyBind => ({
  kind: 'key',
  code,
  ctrl: false,
  shift: false,
  alt: false,
  meta: false,
})

function fixture() {
  const time = new ManualTime()
  const gate = new MicGate(time)
  const input = addBind(
    addBind({ ...DEFAULT_VOICE_INPUT, mode: 'ptt' }, 'talk', key('KeyV')),
    'talk',
    { kind: 'mouse', button: 3 }
  )
  gate.configure(input)
  const registrations: {
    serial: number
    events: (value: unknown) => void
    setup: boolean
    actions: VoiceAction[]
  }[] = []
  const stops: number[] = []
  const actions: VoiceAction[] = []
  const status = { live: true, system: 'ready', current: true, focused: false, typing: false }
  const voice = new DesktopVoiceShortcuts({
    check: async () => status.system,
    listen: async (serial, shortcuts, _direct, setup, events) => {
      registrations.push({ serial, setup, events, actions: shortcuts.map(s => s.action) })
    },
    renew: async () => status.live,
    stop: async serial => {
      stops.push(serial)
    },
  })
  const call = {
    gate,
    current: () => status.current,
    focused: () => status.focused,
    typing: () => status.typing,
    act: () => (action: VoiceAction) => {
      actions.push(action)
    },
  }
  return { time, gate, input, registrations, stops, actions, status, voice, call }
}

test('checking availability or opening settings outside a call registers no shortcuts', async () => {
  const { voice, registrations, status, call, input } = fixture()
  status.system = 'setup'
  await voice.check(false)
  voice.setUp()
  expect(voice.status()).toBe('setup')
  expect(registrations).toEqual([])
  status.current = false
  voice.join(input, call)()
  expect(voice.inCall()).toBe(false)
  expect(registrations).toEqual([])
})

test('background holds combine and release across focus changes and toggle actions fire once per press', () => {
  const { voice, input, call, registrations, gate, time, status, actions, stops } = fixture()
  const leave = voice.join(input, call)
  const r = registrations[0]
  r.events({ kind: 'status', state: 'ready' })
  const talk = r.actions.indexOf('talk')
  const mute = r.actions.indexOf('toggleMute')
  const send = (index: number, down: boolean) => r.events({ kind: 'bind', index, down })
  send(talk, true)
  send(talk + 1, true)
  send(talk, false)
  time.advance(50)
  expect(gate.open()).toBe(true)
  status.focused = true
  send(talk + 1, false)
  time.advance(20)
  expect(gate.open()).toBe(false)
  send(talk, true)
  expect(gate.open()).toBe(false)
  status.focused = false
  send(mute, true)
  send(mute, true)
  send(mute, false)
  send(mute, true)
  expect(actions).toEqual(['toggleMute', 'toggleMute'])
  send(talk, true)
  leave()
  expect(gate.open()).toBe(false)
  send(talk, true)
  expect(gate.open()).toBe(false)
  expect(stops).toEqual([r.serial + 1])
})

test('a new registration, key recorder, screen lock or lost call makes stale native presses harmless', () => {
  const { voice, input, call, registrations, gate, status, stops } = fixture()
  const leaveFirst = voice.join(input, call)
  const old = registrations[0].events
  old({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(true)
  old({ kind: 'release' })
  expect(gate.open()).toBe(false)
  const changed = addBind(input, 'talk', key('F14'))
  gate.configure(changed)
  old({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(false)
  const leaveSecond = voice.join(changed, call)
  const next = registrations[1]
  leaveFirst()
  expect(stops).toHaveLength(1)
  old({ kind: 'bind', index: 0, down: true })
  next.events({ kind: 'bind', index: 99, down: true })
  next.events({ kind: 'bind', index: 0, down: 'true' })
  expect(gate.open()).toBe(false)
  gate.setRecording(true)
  next.events({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(false)
  gate.setRecording(false)
  status.current = false
  next.events({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(false)
  leaveSecond()
  expect(stops[1]).toBeGreaterThan(next.serial)
})

test('portal consent applies to its granted bindings and typing keeps a printable shortcut', async () => {
  const { voice, input, call, registrations, gate, status } = fixture()
  const leave = voice.join(input, call)
  registrations[0].events({ kind: 'status', state: 'setup' })
  voice.setUp()
  const chosen = registrations[1]
  expect(chosen.setup).toBe(true)
  chosen.events({ kind: 'portal', indices: [0] })
  expect(voice.portalOwns(key('KeyV'))).toBe(true)
  expect(voice.portalOwns({ kind: 'mouse', button: 3 })).toBe(false)
  status.focused = true
  status.typing = true
  chosen.events({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(false)
  chosen.events({ kind: 'bind', index: 0, down: false })
  status.typing = false
  chosen.events({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(true)
  chosen.events({ kind: 'release' })
  chosen.events({ kind: 'portal', indices: [] })
  expect(voice.status()).toBe('setup')
  expect(gate.open()).toBe(false)
  leave()
  await flush()
})

test('Input Monitoring is retried on permission change only for the active call', async () => {
  const { voice, input, call, registrations, status } = fixture()
  const leave = voice.join(input, call)
  registrations[0].events({ kind: 'status', state: 'permission' })
  status.system = 'permission'
  await voice.check(false)
  expect(registrations).toHaveLength(1)
  status.system = 'ready'
  await voice.check(false)
  expect(registrations).toHaveLength(2)
  leave()
  await voice.check(false)
  expect(registrations).toHaveLength(2)
  expect(voice.inCall()).toBe(false)
})

test('direct input is opt-in on this device and older settings use the default', () => {
  const { input } = fixture()
  const encoded = JSON.parse(VOICE_INPUT.encode({ ...input, direct: true })!)
  expect(VOICE_INPUT.decode(JSON.stringify(encoded)).direct).toBe(true)
  delete encoded.direct
  expect(VOICE_INPUT.decode(JSON.stringify(encoded)).direct).toBe(false)
})

test('an unresponsive registration closes the gate and a current call may register again', async () => {
  const { voice, input, call, registrations, status, gate } = fixture()
  const leave = voice.join(input, call)
  registrations[0].events({ kind: 'bind', index: 0, down: true })
  expect(gate.open()).toBe(true)
  status.live = false
  await voice.renew()
  expect(registrations).toHaveLength(2)
  expect(gate.open()).toBe(false)
  leave()
  await voice.renew()
  expect(registrations).toHaveLength(2)
})
