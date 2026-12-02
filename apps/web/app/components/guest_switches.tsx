'use client'
import { GUEST_VOICE_OFF, GUEST_VOICE_ON } from '../lib/guest_voice'
import { SettingSwitch } from './settings_fields'

// Whether guests may send text, and talk in voice, in a server or a published P2P server. Each
// also needs the site's own switch; while that is off, it can only be turned off.

export function GuestChatSwitch({
  on,
  site,
  disabled,
  onChange,
}: {
  on: boolean
  site: boolean
  disabled: boolean
  onChange: (on: boolean) => void
}) {
  return (
    <SettingSwitch
      label="Guests can send messages"
      hint={
        site
          ? 'Allows text and replies in writable text channels.'
          : 'Guest text chat is turned off for this site.'
      }
      value={on}
      disabled={disabled || (!on && !site)}
      onChange={onChange}
    />
  )
}

export function GuestVoiceSwitch({
  on,
  site,
  disabled,
  onChange,
}: {
  on: boolean
  site: boolean
  disabled: boolean
  onChange: (on: boolean) => void
}) {
  return (
    <SettingSwitch
      label="Guests can use voice"
      hint={
        !site ? 'Guest voice is turned off for this site.' : on ? GUEST_VOICE_ON : GUEST_VOICE_OFF
      }
      value={on}
      disabled={disabled || (!on && !site)}
      onChange={onChange}
    />
  )
}
