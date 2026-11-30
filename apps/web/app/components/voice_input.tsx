'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { Mic, Plus, X } from 'lucide-react'
import { micGate } from '../lib/mic_gate'
import { haptic, inShell } from '../lib/platform'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import { loadVoiceInput, pttTone, saveVoiceInput, typesText, voiceKey } from '../lib/voice_keys'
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
  type Recording,
  type ReleaseDelay,
  type VoiceInput,
} from '../lib/voice_input'
import { Button, CallButton, Chip, IconButton } from './controls'
import { notAName } from '../lib/names'
import { Choice } from './friends'
import { Row, Stack } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'

const subscribe = (fn: () => void) => micGate.subscribe(fn)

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

// The voice keys of this page: push to talk while the page has the focus. Losing the focus or
// hiding the page lets go of every key, so the microphone never stays open. `inCall`: a call holds
// the microphone, so the keys are taken from the page.
export function VoiceKeys({ inCall }: { inCall: () => boolean }) {
  useEffect(() => {
    loadVoiceInput()
    const key = (type: 'down' | 'up') => (e: KeyboardEvent) => {
      if (voiceKey(micGate, type, e, typesText(e.target)) && inCall()) e.preventDefault()
    }
    const down = key('down')
    const up = key('up')
    const away = () => micGate.releaseAll()
    const hidden = () => {
      if (document.visibilityState === 'hidden') away()
    }
    let talking = micGate.talking()
    const off = micGate.subscribe(() => {
      const now = micGate.talking()
      if (now === talking) return
      talking = now
      if (micGate.settings().sounds && micGate.settings().mode === 'ptt' && inCall()) pttTone(now)
    })
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('blur', away)
    window.addEventListener('pagehide', away)
    document.addEventListener('visibilitychange', hidden)
    return () => {
      off()
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('blur', away)
      window.removeEventListener('pagehide', away)
      document.removeEventListener('visibilitychange', hidden)
      away()
    }
  }, [inCall])
  return null
}

// Hold to talk, for touch screens in push to talk.
export function TalkButton() {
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

// Takes the next key pressed (Escape stops) and hands it over.
function KeyRecorder({
  onBind,
  onStop,
}: {
  onBind: (input: VoiceInput) => void
  onStop: () => void
}) {
  useEffect(() => {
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
          onStop()
          return
        case 'bind':
          onBind(addBind(micGate.settings(), 'talk', next.bind))
          onStop()
      }
    }
    const down = step('down')
    const up = step('up')
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('blur', onStop)
    return () => {
      window.removeEventListener('keydown', down, true)
      window.removeEventListener('keyup', up, true)
      window.removeEventListener('blur', onStop)
    }
  }, [onBind, onStop])
  return (
    <p role="status" className="text-sm text-primary">
      Press a key. Escape cancels.
    </p>
  )
}

// Voice and video on this device: how the microphone sends, and the push to talk keys.
export function VoiceInputSetting() {
  const input = useVoiceInput()
  const coarse = useMedia(COARSE_QUERY)
  const [recording, setRecording] = useState(false)
  useEffect(() => loadVoiceInput(), [])
  const save = (next: VoiceInput) => saveVoiceInput(next)
  const ptt = input.mode === 'ptt'
  const binds = input.binds.talk
  return (
    <Stack gap="md">
      <Choice
        label="Input mode"
        value={input.mode}
        options={INPUT_MODE_CHOICES}
        onChange={mode => {
          save(withMode(input, mode))
          if (mode === 'ptt' && input.binds.talk.length === 0 && !coarse) setRecording(true)
        }}
      />
      {ptt && (
        <SettingNotes>
          <p className="text-sm text-on-surface">Push to talk keys</p>
          <Row gap="sm" wrap>
            {binds.map(bind => (
              <Chip key={JSON.stringify(bind)} on as="toggle" plain>
                <Row gap="2xs">
                  <kbd className="font-mono text-sm">{bindLabel(bind)}</kbd>
                  <IconButton
                    icon={X}
                    size="xs"
                    label={notAName(`Remove ${bindLabel(bind)}`)}
                    onClick={() => save(removeBind(input, 'talk', bind))}
                  />
                </Row>
              </Chip>
            ))}
            {binds.length < MAX_BINDS && !recording && (
              <Button variant="tonal" icon={Plus} onClick={() => setRecording(true)}>
                {binds.length === 0 ? 'Set a push to talk key' : 'Add a key'}
              </Button>
            )}
          </Row>
          {recording && <KeyRecorder onBind={save} onStop={() => setRecording(false)} />}
          {binds.length === 0 && !recording && (
            <p className="text-xs text-on-surface-variant">
              {coarse
                ? 'Hold the talk button in the call to speak.'
                : 'Set a push to talk key. Until then, nothing you say is sent.'}
            </p>
          )}
          {!inShell() && (
            <p className="text-xs text-on-surface-variant">
              Push to talk works while this tab has the focus.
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
    </Stack>
  )
}
