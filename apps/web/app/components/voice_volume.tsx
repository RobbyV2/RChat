'use client'
import { useState } from 'react'
import { callControl } from '../lib/call_sounds'
import type { Anchor } from './ui'
import type { CallPlace } from '../lib/client/calls'
import {
  MAX_VOICE_VOLUME,
  playbackKey,
  setLevel,
  useVoiceLevel,
  type PlaybackKind,
  type VoiceLevel,
} from '../lib/voice_volume'
import { Button, Slider } from './controls'
import { Surface } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Anchored } from './ui'

export function VolumeOptions({
  place,
  person,
  kind,
  anchor,
  onClose,
}: {
  place: CallPlace
  person: string
  kind: PlaybackKind
  anchor: Anchor
  onClose: () => void
}) {
  const key = playbackKey(place, person, kind)
  const level = useVoiceLevel(key)
  const [failed, setFailed] = useState(false)
  const label = kind === 'screen' ? 'Stream volume' : 'User volume'
  const maximum = typeof AudioContext === 'function' ? MAX_VOICE_VOLUME : 100
  const volume = Math.min(level.volume, maximum)
  const change = (patch: Partial<VoiceLevel>) => {
    if (!key || key !== playbackKey(place, person, kind)) return
    const saved = setLevel(key, patch)
    setFailed(!saved)
    if (saved && patch.muted !== undefined && patch.muted !== level.muted)
      callControl(place.account, patch.muted ? 'playback-off' : 'playback-on')
  }
  if (!key) return null
  return (
    <Anchored anchor={anchor} label={label} size="list" onClose={onClose}>
      <Surface tone="plain" pad="2xs">
        <SettingNotes>
          <Slider
            label={label}
            shown={`${volume}%`}
            min={0}
            max={maximum}
            step={1}
            value={volume}
            onChange={volume => change({ volume })}
          />
        </SettingNotes>
        <SettingSwitch
          label="Mute for me"
          value={level.muted}
          onChange={muted => change({ muted })}
        />
        <SettingNotes>
          {failed && (
            <p role="alert" className="text-xs text-error">
              Couldn't save the volume on this device.
            </p>
          )}
          <Button variant="tonal" place="self-end" onClick={onClose}>
            Done
          </Button>
        </SettingNotes>
      </Surface>
    </Anchored>
  )
}
