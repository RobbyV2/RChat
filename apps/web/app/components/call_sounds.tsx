'use client'

import { useEffect, useRef, useState } from 'react'
import { CallPlayer, type CallCue, type CallSample } from '../lib/call_samples'
import { saveSounds, soundPrefs, watchCallSounds, type CallSoundPrefs } from '../lib/call_sounds'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import { useLive } from '../lib/place/react'
import { Button, Select, Slider } from './controls'
import { Row } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

export function CallSounds() {
  useEffect(() => watchCallSounds(client.calls), [])
  return null
}

const samples = {
  incoming: 'Incoming call',
  join: 'You joined',
  leave: 'You left',
  arrival: 'Someone joined',
  departure: 'Someone left',
  ended: 'Call ended',
  mute: 'Microphone muted',
  unmute: 'Microphone unmuted',
  deafen: 'Deafened',
  undeafen: 'Undeafened',
  'playback-off': 'Person or stream muted',
  'playback-on': 'Person or stream unmuted',
} satisfies Record<CallCue | 'incoming', string>

export function CallSoundSettings() {
  const account = useAccount()
  const prefs = useLive(soundPrefs)
  const [failed, setFailed] = useState(false)
  const [sample, setSample] = useState<CallSample>('incoming')
  const preview = useRef<CallPlayer | null>(null)
  const change = (patch: Partial<CallSoundPrefs>) => {
    setFailed(!saveSounds(patch))
    if (patch.volume !== undefined) preview.current?.volume(patch.volume)
    else preview.current?.close()
  }
  useEffect(() => () => preview.current?.close(), [account])
  const play = () => {
    preview.current?.close()
    preview.current = new CallPlayer(account.voiceDevices)
    preview.current.play(sample, prefs.volume)
  }
  return (
    <>
      <SettingNotes>
        <p className={sectionCls}>Call sounds</p>
      </SettingNotes>
      <SettingSwitch
        label="Incoming ringtone"
        hint="Respects muted conversations and quiet hours."
        value={prefs.incoming}
        onChange={incoming => change({ incoming })}
      />
      <SettingSwitch
        label="Your call sounds"
        hint="When you join or leave, a call ends, or you use mute, push to mute or deafen."
        value={prefs.calls}
        onChange={calls => change({ calls })}
      />
      <SettingSwitch
        label="People joining or leaving"
        hint="When others enter or leave your voice channel or stage."
        value={prefs.people}
        onChange={people => change({ people })}
      />
      <SettingNotes>
        <Slider
          label="Call sound volume"
          hint="Applies to all accounts on this device. Voice volume stays the same."
          min={0}
          max={100}
          step={1}
          value={prefs.volume}
          shown={`${prefs.volume}%`}
          onChange={volume => change({ volume })}
        />
        <Row gap="sm" wrap>
          <Select
            label="Sound to preview"
            labelShown={false}
            value={sample}
            onChange={e => setSample(e.target.value as CallSample)}
          >
            {Object.entries(samples).map(([key, name]) => (
              <option key={key} value={key}>
                {name}
              </option>
            ))}
          </Select>
          <Button variant="tonal" disabled={prefs.volume === 0} onClick={play}>
            Preview sound
          </Button>
        </Row>
        {failed && <p role="alert">Couldn’t save call sounds on this device.</p>}
      </SettingNotes>
    </>
  )
}
