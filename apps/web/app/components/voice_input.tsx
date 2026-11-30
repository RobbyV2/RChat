'use client'

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Mic, Plus, X } from 'lucide-react'
import type { Cancel } from '../lib/clock'
import { micGate } from '../lib/mic_gate'
import { haptic, inShell, time } from '../lib/platform'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import {
  loadVoiceInput,
  padButtons,
  pttTone,
  saveVoiceInput,
  typesText,
  usesPad,
  voiceKey,
  voicePad,
  type VoiceAct,
} from '../lib/voice_keys'
import {
  INPUT_MODE_CHOICES,
  MAX_BINDS,
  RECORDING,
  RELEASE_DELAYS,
  addBind,
  bindLabel,
  needsKey,
  recordKey,
  releaseLabel,
  removeBind,
  withMode,
  VOICE_ACTION_LABELS,
  actionsFor,
  type Bind,
  type Recording,
  type ReleaseDelay,
  type VoiceAction,
  type VoiceInput,
} from '../lib/voice_input'
import { Button, CallButton, Chip, IconButton } from './controls'
import { notAName } from '../lib/names'
import { Choice } from './friends'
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
export function VoiceKeys({ active, act }: { active: boolean; act: () => VoiceAct }) {
  const hasPad = usesPad(useVoiceInput())
  const recording = useSyncExternalStore(
    subscribe,
    () => micGate.recordingKeys(),
    () => false
  )
  useEffect(() => loadVoiceInput(), [])
  useEffect(() => {
    if (!active || recording) return
    const inCall = () => act() !== null
    const key = (type: 'down' | 'up') => (e: KeyboardEvent) => {
      if (voiceKey(micGate, type, e, typesText(e.target), act())) e.preventDefault()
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
      if (micGate.settings().sounds && micGate.settings().mode === 'ptt' && inCall()) pttTone(now)
    })
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('focus', focus)
    window.addEventListener('blur', away)
    window.addEventListener('pagehide', away)
    document.addEventListener('visibilitychange', focus)
    return () => {
      off()
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('focus', focus)
      window.removeEventListener('blur', away)
      window.removeEventListener('pagehide', away)
      document.removeEventListener('visibilitychange', focus)
      away()
    }
  }, [act, active, hasPad, recording])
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
    <Row gap="xs" place="w-full">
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
      className={`shrink-0 text-xs font-medium ${talking ? 'text-status-green' : 'text-on-surface-variant'}`}
    >
      {needsKey(input) && !coarse ? 'Set a push to talk key' : talking ? 'Talking' : 'Push to talk'}
    </span>
  )
}

const DELAY_CHOICES = RELEASE_DELAYS.map(ms => ({ value: String(ms), label: releaseLabel(ms) }))

// Takes the next key or gamepad button pressed (Escape stops) and hands over its bind.
function KeyRecorder({ onBind, onStop }: { onBind: (bind: Bind) => void; onStop: () => void }) {
  const done = useRef({ onBind, onStop })
  done.current = { onBind, onStop }
  useEffect(() => {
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
    const down = step('down')
    const up = step('up')
    const stop = () => done.current.onStop()
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('blur', stop)
    return () => {
      micGate.setRecording(false)
      stopPads()
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('blur', stop)
    }
  }, [])
  return (
    <p role="status" className="text-sm text-primary">
      Press a key or a gamepad button. Escape cancels.
    </p>
  )
}

// One action's keys: each with a remove button, and a button that takes another.
function ActionKeys({
  action,
  input,
  recording,
  onRecord,
  save,
}: {
  action: VoiceAction
  input: VoiceInput
  recording: boolean
  onRecord: (action: VoiceAction | null) => void
  save: (input: VoiceInput) => void
}) {
  const binds = input.binds[action]
  const label = VOICE_ACTION_LABELS[action]
  return (
    <Stack gap="xs">
      <p className="text-sm text-on-surface">{label}</p>
      <Row gap="sm" wrap>
        {binds.map(bind => (
          <Chip key={JSON.stringify(bind)} on as="toggle" plain>
            <Row gap="2xs">
              <kbd className="font-mono text-sm">{bindLabel(bind)}</kbd>
              <IconButton
                icon={X}
                size="xs"
                label={notAName(`Remove ${bindLabel(bind)} from ${label}`)}
                onClick={() => save(removeBind(input, action, bind))}
              />
            </Row>
          </Chip>
        ))}
        {binds.length < MAX_BINDS && !recording && (
          <Button variant="tonal" icon={Plus} onClick={() => onRecord(action)}>
            {action === 'talk' && binds.length === 0 ? 'Set a push to talk key' : 'Add a key'}
          </Button>
        )}
      </Row>
      {recording && (
        <KeyRecorder
          onBind={bind => save(addBind(micGate.settings(), action, bind))}
          onStop={() => onRecord(null)}
        />
      )}
    </Stack>
  )
}

// Voice and video on this device: how the microphone sends, and the keys of the voice actions.
export function VoiceInputSetting() {
  const input = useVoiceInput()
  const coarse = useMedia(COARSE_QUERY)
  const [recording, setRecording] = useState<VoiceAction | null>(null)
  useEffect(() => loadVoiceInput(), [])
  const save = (next: VoiceInput) => saveVoiceInput(next)
  const ptt = input.mode === 'ptt'
  return (
    <Stack gap="md">
      <Choice
        label="Input mode"
        value={input.mode}
        options={INPUT_MODE_CHOICES}
        onChange={mode => {
          save(withMode(input, mode))
          if (mode === 'ptt' && input.binds.talk.length === 0 && !coarse) setRecording('talk')
        }}
      />
      {ptt && (
        <SettingNotes>
          {needsKey(input) && recording !== 'talk' && (
            <p className="text-xs text-on-surface-variant">
              {coarse
                ? 'Hold the talk button in the call to speak.'
                : 'Set a push to talk key. Until then, nothing you say is sent.'}
            </p>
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
        </SettingNotes>
      )}
      <SettingNotes>
        <p className={sectionCls}>Voice keybinds</p>
        {actionsFor(input.mode).map(action => (
          <ActionKeys
            key={action}
            action={action}
            input={input}
            recording={recording === action}
            onRecord={setRecording}
            save={save}
          />
        ))}
        <p className="text-xs text-on-surface-variant">
          {inShell()
            ? 'The keys work while the app has the focus.'
            : 'The keys work while this tab has the focus.'}{' '}
          A key that types is ignored while you type in a text field.
        </p>
      </SettingNotes>
    </Stack>
  )
}
