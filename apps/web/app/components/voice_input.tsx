'use client'

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Mic, Plus } from 'lucide-react'
import type { Cancel } from '../lib/clock'
import type { CallClaim } from '../lib/client/calls'
import type { VoiceDevices } from '../lib/voice_devices'
import { noiseSupported, useMicLevel, useNoiseState, type MicLevel } from '../lib/mic'
import { micGate } from '../lib/mic_gate'
import { meterAt, startMicTest, stopMicTest, useMicTest } from '../lib/mic_test'
import { useAccount, useCallClaim } from '../lib/client/react'
import { useDisplay } from '../lib/display_store'
import { desktopInfo, haptic, inShell, time } from '../lib/platform'
import { desktopVoice, shortcutMouse } from '../lib/platform/voice_shortcuts'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import {
  loadVoiceInput,
  padButtons,
  TalkSounds,
  saveVoiceInput,
  typesText,
  usesPad,
  voiceKey,
  voiceMouse,
  voicePad,
  type VoiceAct,
} from '../lib/voice_keys'
import {
  INPUT_MODE_CHOICES,
  NOISE_CHOICES,
  SENSITIVITY_CHOICES,
  noiseModel,
  MAX_BINDS,
  RECORDING,
  RELEASE_DELAYS,
  addBind,
  bindLabel,
  bindOwner,
  defaultBinds,
  keyActionLabel,
  needsKey,
  recordKey,
  releaseLabel,
  removeBind,
  resetBinds,
  sameBinds,
  withMode,
  actionsFor,
  type Bind,
  type Recording,
  type NoiseChoice,
  type ReleaseDelay,
  type Sensitivity,
  type SensitivityMode,
  type KeyAction,
  type VoiceInput,
} from '../lib/voice_input'
import { shortcutOf } from '../lib/shortcuts'
import { Button, CallButton, InputChip, LinkButton, Slider } from './controls'
import { notAName } from '../lib/names'
import { Choice } from './friends'
import { DeviceLists } from './voice_devices'
import { Row, Stack } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

const subscribe = (fn: () => void) => micGate.subscribe(fn)

const PAD_POLL_MS = 25

export const useVoiceInput = (): VoiceInput =>
  useSyncExternalStore(
    subscribe,
    () => micGate.settings(),
    () => micGate.settings()
  )

// Whether push to talk holds the microphone open now.
export const useTalking = (): boolean =>
  useSyncExternalStore(
    subscribe,
    () => micGate.talking(),
    () => false
  )

// The voice keys of this page, while it has the focus: keys and gamepad buttons. Losing the focus
// or hiding the page lets go of every key, so the microphone never stays open. `act` runs the press
// actions of the call there is, and is null outside one (then no key is taken from the page).
export function VoiceKeys({
  active,
  act,
  systemCall,
  devices = systemCall?.account.voiceDevices,
}: {
  active: boolean
  act: () => VoiceAct
  systemCall?: CallClaim | null
  devices?: VoiceDevices
}) {
  const input = useVoiceInput()
  const hasPad = usesPad(input)
  const recording = useSyncExternalStore(
    subscribe,
    () => micGate.recordingKeys(),
    () => false
  )
  useEffect(() => loadVoiceInput(), [])
  useEffect(() => {
    if (!systemCall || !active || recording || !inShell() || !desktopInfo()) return
    const close = desktopVoice.join(input, {
      gate: micGate,
      act,
      current: systemCall.current,
      focused: () => document.hasFocus(),
      typing: () => typesText(document.activeElement),
    })
    const heartbeat = time().every(30_000, () => {
      if (systemCall.current()) void desktopVoice.renew()
      else close()
    })
    const focus = () => void desktopVoice.check(input.direct)
    window.addEventListener('focus', focus)
    window.addEventListener('pagehide', close)
    return () => {
      window.removeEventListener('focus', focus)
      window.removeEventListener('pagehide', close)
      heartbeat()
      close()
    }
  }, [act, active, input, recording, systemCall])
  useEffect(() => {
    if (!active || recording) return
    const sounds = devices && new TalkSounds(devices)
    const inCall = () => act() !== null
    const key = (type: 'down' | 'up') => (e: KeyboardEvent) => {
      if (type === 'down' && e.target instanceof Element && e.target.closest('[data-call-devices]'))
        return
      if (voiceKey(micGate, type, e, typesText(e.target), act(), b => desktopVoice.portalOwns(b)))
        e.preventDefault()
    }
    let stopPads: Cancel | null = null
    const startPads = () => {
      if (stopPads || !hasPad || typeof navigator.getGamepads !== 'function') return
      // A button already held when the tab gains focus or the recorder closes needs a fresh press.
      let pads = padButtons(navigator.getGamepads())
      stopPads = time().every(PAD_POLL_MS, () => {
        const now = padButtons(navigator.getGamepads())
        const run = act()
        for (const b of now) if (!pads.has(b)) voicePad(micGate, b, true, run)
        for (const b of pads) if (!now.has(b)) voicePad(micGate, b, false, run)
        pads = now
      })
    }
    const mouse = (down: boolean) => (e: MouseEvent) => {
      if (!shortcutMouse(e.button) || desktopVoice.portalOwns({ kind: 'mouse', button: e.button }))
        return
      if (voiceMouse(micGate, e.button, down, act())) e.preventDefault()
    }
    const mouseDown = mouse(true)
    const mouseUp = mouse(false)
    const click = (e: MouseEvent) => {
      if (
        actionsFor(micGate.settings().mode).some(a =>
          micGate.settings().binds[a].some(b => b.kind === 'mouse' && b.button === e.button)
        )
      )
        e.preventDefault()
    }
    const down = key('down')
    const up = key('up')
    const away = () => {
      stopPads?.()
      stopPads = null
      micGate.releaseAll()
    }
    const focus = () => {
      if (document.visibilityState === 'visible' && document.hasFocus()) startPads()
      else away()
    }
    focus()
    let talking = micGate.talking()
    const off = micGate.subscribe(() => {
      const now = micGate.talking()
      if (now === talking) return
      talking = now
      const self =
        systemCall?.remoteVoice?.view.get().audio ?? systemCall?.account.store.getState().selfAudio
      if (self?.deafened || self?.muted) return
      if (micGate.settings().sounds && micGate.settings().mode === 'ptt' && inCall())
        sounds?.tone(now)
    })
    if (systemCall && inShell() && desktopInfo()) {
      window.addEventListener('mousedown', mouseDown, true)
      window.addEventListener('mouseup', mouseUp, true)
      window.addEventListener('auxclick', click, true)
    }
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('focus', focus)
    window.addEventListener('blur', away)
    window.addEventListener('pagehide', away)
    document.addEventListener('visibilitychange', focus)
    return () => {
      off()
      sounds?.close()
      window.removeEventListener('mousedown', mouseDown, true)
      window.removeEventListener('mouseup', mouseUp, true)
      window.removeEventListener('auxclick', click, true)
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('focus', focus)
      window.removeEventListener('blur', away)
      window.removeEventListener('pagehide', away)
      document.removeEventListener('visibilitychange', focus)
      away()
    }
  }, [act, active, devices, hasPad, recording, systemCall])
  return null
}

// Hold to talk, for touch screens in push to talk.
export function TalkButton({ showStatus = true }: { showStatus?: boolean }) {
  const input = useVoiceInput()
  const talking = useTalking()
  const coarse = useMedia(COARSE_QUERY)
  if (input.mode !== 'ptt' || !coarse) return null
  const stop = () => micGate.release('talk', 'touch')
  return (
    <Row gap="xs" wrap justify="center" place="w-full">
      <CallButton
        icon={Mic}
        tone={talking ? 'on' : 'idle'}
        size="bar"
        label="Hold to talk"
        pressed={talking}
        onPointerDown={e => {
          e.currentTarget.setPointerCapture(e.pointerId)
          micGate.press('talk', 'touch')
          haptic()
        }}
        onPointerUp={stop}
        onPointerCancel={stop}
        onLostPointerCapture={stop}
        onContextMenu={e => e.preventDefault()}
      />
      {showStatus && <PttStatus />}
    </Row>
  )
}

// "Push to talk" in the voice bar, lit while the microphone is open.
export function PttStatus() {
  const input = useVoiceInput()
  const talking = useTalking()
  const coarse = useMedia(COARSE_QUERY)
  if (input.mode !== 'ptt') return null
  return (
    <span
      role="status"
      className={`min-w-0 text-xs font-medium wrap-anywhere ${talking ? 'text-status-green' : 'text-on-surface-variant'}`}
    >
      {needsKey(input) && !coarse ? 'Set a push to talk key' : talking ? 'Talking' : 'Push to talk'}
    </span>
  )
}

const DELAY_CHOICES = RELEASE_DELAYS.map(ms => ({ value: String(ms), label: releaseLabel(ms) }))

// Takes the next key or gamepad button pressed (Escape stops) and hands over its bind.
function KeyRecorder({ onBind, onStop }: { onBind: (bind: Bind) => void; onStop: () => void }) {
  const prompt = useRef<HTMLParagraphElement>(null)
  const done = useRef({ onBind, onStop })
  done.current = { onBind, onStop }
  useEffect(() => {
    // Choosing push to talk can start the recorder from the device settings above.
    prompt.current?.scrollIntoView({ block: 'nearest' })
    micGate.setRecording(true)
    let state: Recording = RECORDING
    const step = (type: 'down' | 'up') => (e: KeyboardEvent) => {
      e.preventDefault()
      e.stopPropagation()
      const next = recordKey(state, type, e)
      switch (next.kind) {
        case 'wait':
          state = next.next
          return
        case 'cancel':
          done.current.onStop()
          return
        case 'bind':
          done.current.onBind(next.bind)
          done.current.onStop()
      }
    }
    const pads = () =>
      typeof navigator.getGamepads === 'function' ? padButtons(navigator.getGamepads()) : new Set()
    const before = pads()
    const stopPads = time().every(PAD_POLL_MS, () => {
      const fresh = [...pads()].find(b => !before.has(b))
      if (fresh === undefined) return
      done.current.onBind({ kind: 'pad', button: fresh as number })
      done.current.onStop()
    })
    const mouse = (e: MouseEvent) => {
      if (!inShell() || !desktopInfo() || !shortcutMouse(e.button)) return
      e.preventDefault()
      e.stopPropagation()
      if (e.type !== 'mouseup') return
      // Some desktop webviews deliver the button's release without an auxiliary click. Other
      // webviews send an auxiliary click afterwards, which would navigate back or paste.
      const button = e.button
      const consume = (click: MouseEvent) => {
        if (click.button !== button) return
        click.preventDefault()
        click.stopPropagation()
        window.removeEventListener('auxclick', consume, true)
        remove()
      }
      const remove = time().after(250, () => window.removeEventListener('auxclick', consume, true))
      window.addEventListener('auxclick', consume, true)
      done.current.onBind({ kind: 'mouse', button: e.button })
      done.current.onStop()
    }
    window.addEventListener('mousedown', mouse, true)
    window.addEventListener('mouseup', mouse, true)
    window.addEventListener('auxclick', mouse, true)
    const down = step('down')
    const up = step('up')
    const stop = () => done.current.onStop()
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('blur', stop)
    return () => {
      micGate.setRecording(false)
      window.removeEventListener('mousedown', mouse, true)
      window.removeEventListener('mouseup', mouse, true)
      window.removeEventListener('auxclick', mouse, true)
      stopPads()
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('blur', stop)
    }
  }, [])
  return (
    <p ref={prompt} role="status" className="text-sm text-primary">
      {inShell() && desktopInfo()
        ? 'Press a key, a middle or side mouse button, or a gamepad button.'
        : 'Press a key or a gamepad button.'}{' '}
      Escape cancels.
    </p>
  )
}

// One action's keys: each with a remove button, a button that takes another, and Reset while
// they differ from the defaults. A key another action or a fixed shortcut uses is refused.
export function ActionKeys({
  action,
  input,
  recording,
  onRecord,
  save,
}: {
  action: KeyAction
  input: VoiceInput
  recording: boolean
  onRecord: (action: KeyAction | null) => void
  save: (input: VoiceInput) => void
}) {
  const binds = input.binds[action]
  const label = keyActionLabel(action)
  const [refused, setRefused] = useState<string | null>(null)
  const take = (bind: Bind) => {
    const now = micGate.settings()
    const owner = bindOwner(now, bind)
    const fixed = shortcutOf(bind)
    const usedFor =
      owner !== null && owner !== action ? keyActionLabel(owner) : (fixed?.action ?? null)
    setRefused(usedFor === null ? null : `${bindLabel(bind)} is already used for ${usedFor}.`)
    if (usedFor === null) save(addBind(now, action, bind))
  }
  const changed = !sameBinds(binds, defaultBinds()[action])
  return (
    <Stack gap="xs">
      <Row gap="sm" justify="between">
        <p className="text-sm text-on-surface">{label}</p>
        {changed && !recording && (
          <LinkButton onClick={() => save(resetBinds(input, action))}>Reset</LinkButton>
        )}
      </Row>
      <Row gap="sm" wrap>
        {binds.map(bind => (
          <InputChip
            key={JSON.stringify(bind)}
            remove={{
              label: notAName(`Remove ${bindLabel(bind)} from ${label}`),
              run: () => save(removeBind(input, action, bind)),
            }}
          >
            <kbd className="font-mono text-sm">{bindLabel(bind)}</kbd>
          </InputChip>
        ))}
        {binds.length < MAX_BINDS && !recording && (
          <Button
            variant="tonal"
            icon={Plus}
            onClick={() => {
              setRefused(null)
              onRecord(action)
            }}
          >
            {action === 'talk' && binds.length === 0 ? 'Set a push to talk key' : 'Add a key'}
          </Button>
        )}
      </Row>
      {recording && <KeyRecorder onBind={take} onStop={() => onRecord(null)} />}
      {refused && (
        <p role="status" className="text-sm text-error">
          {refused}
        </p>
      )}
    </Stack>
  )
}

export function SystemShortcutSettings({
  input,
  save,
}: {
  input: VoiceInput
  save: (input: VoiceInput) => void
}) {
  const status = useSyncExternalStore(desktopVoice.subscribe, desktopVoice.status, () => null)
  const os = inShell() ? desktopInfo()?.os : undefined
  const inCall = useSyncExternalStore(desktopVoice.subscribe, desktopVoice.inCall, () => false)
  useEffect(() => {
    if (!os) return
    const update = () => {
      void desktopVoice.check(input.direct)
    }
    update()
    window.addEventListener('focus', update)
    return () => window.removeEventListener('focus', update)
  }, [os, input.direct, inCall])
  return (
    <>
      {os === 'linux' && (
        <SettingSwitch
          label="Direct input"
          hint="Use readable Linux input devices for shortcuts while your login session is unlocked."
          value={input.direct}
          onChange={direct => save({ ...input, direct })}
        />
      )}
      <p className="text-xs text-on-surface-variant">
        {!os
          ? inShell()
            ? 'The keys work while the app has the focus.'
            : 'The keys work while this tab has the focus.'
          : status === 'focused'
            ? "System-wide keys aren't available on this desktop. They work while the app is focused."
            : status === 'permission'
              ? 'Allow Input Monitoring to use voice keys while other apps have focus.'
              : status === 'setup' && !inCall
                ? 'Join a call to set up system-wide keys with your desktop.'
                : status === 'setup'
                  ? 'Set up your voice shortcuts with your desktop.'
                  : status === 'ready' || status === 'portal'
                    ? 'System-wide keys work during a call.'
                    : 'Voice keys work while the app has the focus.'}{' '}
        A key that types is ignored while you type in a text field.
      </p>
      {os && status === 'permission' && (
        <Button variant="tonal" onClick={() => void desktopVoice.check(input.direct, true)}>
          Allow Input Monitoring
        </Button>
      )}
      {os && (status === 'setup' || status === 'portal') && inCall && (
        <Button variant="tonal" onClick={() => desktopVoice.setUp()}>
          Set up system-wide keys
        </Button>
      )}
    </>
  )
}

export function CameraViewSettings() {
  const show = useDisplay(s => s.display.showOwnCamera)
  const mirror = useDisplay(s => s.display.mirrorOwnCamera)
  const change = useDisplay(s => s.change)
  return (
    <>
      <SettingSwitch
        label="Show my camera to me"
        hint="Other participants can still watch when you hide your own view."
        value={show}
        onChange={showOwnCamera => change({ showOwnCamera })}
      />
      <SettingSwitch
        label="Mirror my camera"
        hint="Flip your own view horizontally."
        value={mirror}
        onChange={mirrorOwnCamera => change({ mirrorOwnCamera })}
      />
    </>
  )
}

const SENSITIVITY_HINT: Record<SensitivityMode, string> = {
  off: 'Your microphone sends everything it picks up.',
  auto: 'Your microphone sends when you are louder than the room.',
  manual: 'Your microphone sends above the level you set.',
}

// The meter of a microphone test: how loud the microphone is, the level it must pass (the
// mark), and whether it would send now (green).
function MicMeter({ level }: { level: MicLevel }) {
  const at = Math.round(meterAt(level.rms) * 100)
  const mark = Math.round(meterAt(level.threshold) * 100)
  return (
    <div
      role="meter"
      aria-label="Microphone level"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={at}
      data-mic-meter={level.open ? 'open' : 'closed'}
      className="relative h-2 w-full overflow-hidden rounded-full bg-surface-container-highest"
    >
      <div
        style={{ width: `${at}%` }}
        className={`h-full ${level.open ? 'bg-status-green' : 'bg-on-surface-variant'}`}
      />
      <div
        aria-hidden
        data-mic-threshold={mark}
        style={{ left: `${mark}%` }}
        className="absolute inset-y-0 w-0.5 bg-on-surface"
      />
    </div>
  )
}

// A test of the microphone with the setting as it is: the meter shows what it hears and the
// speakers play what it would send.
function MicTest() {
  const devices = useAccount().voiceDevices
  const { running, level, error } = useMicTest()
  useEffect(() => stopMicTest, [devices])
  return (
    <Stack gap="sm">
      <Row gap="sm" wrap>
        <Button
          variant="tonal"
          icon={Mic}
          data-mic-test
          aria-pressed={running}
          onClick={() => (running ? stopMicTest() : void startMicTest(micGate, devices))}
        >
          {running ? 'Stop test' : 'Test microphone'}
        </Button>
        {running && (
          <span className="min-w-0 text-xs text-on-surface-variant">
            You hear what your microphone would send.
          </span>
        )}
      </Row>
      {running && level && <MicMeter level={level} />}
      {error && (
        <p role="alert" className="text-xs text-error">
          {error}
        </p>
      )}
    </Stack>
  )
}

const NOISE_HINT: Record<NoiseChoice, string> = {
  browser: "Your browser's own noise suppression.",
  rnnoise: 'A model on this device cleans the microphone before it is sent.',
  speex: 'A light filter on this device cleans the microphone before it is sent.',
  gtcrn: 'A model on this device cleans the microphone before it is sent.',
  off: 'The microphone is sent as it is.',
}

export const NOISE_UNAVAILABLE = 'Not available on this device'

// What cleans noise out of the microphone. A choice that cannot run here says so, and calls
// then use the browser's own suppression.
function NoiseSettings({ input, save }: { input: VoiceInput; save: (next: VoiceInput) => void }) {
  const failed = useNoiseState(s => s.failed)
  const inCall = useCallClaim() !== null
  const model = noiseModel(input.noise)
  const unavailable = model !== null && (!noiseSupported() || failed.includes(model))
  return (
    <SettingNotes>
      <Choice
        label="Noise suppression"
        value={input.noise}
        options={NOISE_CHOICES}
        onChange={noise => save({ ...input, noise })}
      />
      <p className="text-xs text-on-surface-variant" data-noise-hint>
        {unavailable
          ? `${NOISE_UNAVAILABLE}. Calls use your browser's noise suppression.`
          : NOISE_HINT[input.noise]}
        {inCall ? ' A change starts with your next call.' : ''}
      </p>
    </SettingNotes>
  )
}

// How loud the microphone must be to send in voice activity, with a test of it.
function SensitivitySettings({
  input,
  save,
}: {
  input: VoiceInput
  save: (next: VoiceInput) => void
}) {
  const { mode, level } = input.sensitivity
  const inCall = useCallClaim() !== null
  const gatedNow = useMicLevel(s => s.level !== null)
  const set = (sensitivity: Sensitivity) => save({ ...input, sensitivity })
  return (
    <SettingNotes>
      <Choice
        label="Input sensitivity"
        value={mode}
        options={SENSITIVITY_CHOICES}
        onChange={next => set({ mode: next, level })}
      />
      <p className="text-xs text-on-surface-variant" data-sensitivity-hint>
        {SENSITIVITY_HINT[mode]}
        {mode !== 'off' && inCall && !gatedNow ? ' This starts with your next call.' : ''}
      </p>
      {mode === 'manual' && (
        <Slider
          label="Sensitivity"
          shown={String(level)}
          min={0}
          max={100}
          step={1}
          value={level}
          onChange={next => set({ mode, level: next })}
        />
      )}
      <MicTest />
    </SettingNotes>
  )
}

function StreamWatchSetting() {
  const watch = useDisplay(s => s.display.watchStreams)
  const change = useDisplay(s => s.change)
  return (
    <SettingSwitch
      label="Start watching streams automatically"
      hint="A screen share plays as soon as it starts. Off, you choose with Watch stream."
      value={watch}
      onChange={watchStreams => change({ watchStreams })}
    />
  )
}

export function VoiceInputSetting({
  recordingTalk,
  onRecord,
}: {
  recordingTalk: boolean
  onRecord: (action: 'talk' | null) => void
}) {
  const devices = useAccount().voiceDevices
  const input = useVoiceInput()
  const coarse = useMedia(COARSE_QUERY)
  useEffect(() => loadVoiceInput(), [])
  const save = (next: VoiceInput) => saveVoiceInput(next)
  const ptt = input.mode === 'ptt'
  return (
    <Stack gap="none">
      <DeviceLists devices={devices} />
      <Choice
        label="Input mode"
        value={input.mode}
        options={INPUT_MODE_CHOICES}
        onChange={mode => {
          save(withMode(input, mode))
          onRecord(mode === 'ptt' && input.binds.talk.length === 0 && !coarse ? 'talk' : null)
        }}
      />
      {ptt && (
        <>
          {needsKey(input) && !recordingTalk && (
            <SettingNotes>
              <p className="text-xs text-on-surface-variant">
                {coarse
                  ? 'Hold the talk button in the call to speak.'
                  : 'Set a push to talk key in Keyboard shortcuts. Until then, nothing you say is sent.'}
              </p>
            </SettingNotes>
          )}
          <Choice
            label="Release delay"
            value={String(input.release)}
            options={DELAY_CHOICES}
            onChange={ms => save({ ...input, release: Number(ms) as ReleaseDelay })}
          />
          <SettingSwitch
            label="Push to talk sounds"
            value={input.sounds}
            onChange={sounds => save({ ...input, sounds })}
          />
        </>
      )}
      <NoiseSettings input={input} save={save} />
      {!ptt && <SensitivitySettings input={input} save={save} />}
      {ptt && (
        <SettingNotes>
          <MicTest />
        </SettingNotes>
      )}
      <SettingNotes>
        <p className={sectionCls}>Camera view</p>
      </SettingNotes>
      <CameraViewSettings />
      <SettingNotes>
        <p className={sectionCls}>Streams</p>
      </SettingNotes>
      <StreamWatchSetting />
    </Stack>
  )
}
