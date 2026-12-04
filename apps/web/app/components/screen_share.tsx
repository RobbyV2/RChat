'use client'
import { useEffect, useRef, useState } from 'react'
import { MonitorUp, ScreenShare, ScreenShareOff, Volume2, VolumeOff } from 'lucide-react'
import type { Call, CallState } from '../lib/place/call'
import { unnamed, type Label } from '../lib/names'
import { limitsOf } from '../lib/instance_limits'
import { inShell } from '../lib/platform/desktop'
import { AUDIO_LEFT_OUT, canShareAudio, canShareScreen } from '../lib/screen'
import {
  heightLabel,
  offeredHeights,
  offeredRates,
  PRESET_CHOICES,
  shareTarget,
  targetLine,
  type ShareCaps,
  type ShareHeight,
  type ShareRate,
} from '../lib/screen_options'
import { shareOptions, useShareOptions, useShareSetup } from '../lib/screen_share'
import { useStore } from '../lib/store'
import { Button, CallButton, ListRow } from './controls'
import { Choice } from './friends'
import { Row, Stack, Surface } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Anchored, Dialog, type Anchor } from './ui'

// The screen share controls of a call: what to send before a share starts, and the share
// button's menu while one runs.

export const NO_SHARE_BROWSER = "Screen sharing isn't available in this browser"
export const NO_SHARE_DESKTOP = "Screen sharing isn't available on this desktop"
export const NO_SHARE_AUDIO = "Share audio isn't available in this browser"
const AUDIO_LEFT_OUT_WHY =
  "This browser can't keep the call's own sound out of system audio, so it isn't sent, or everyone would hear an echo. Share a tab to include its audio."

// This device's share setting, read from its storage once shown.
function useOptions() {
  const options = useShareOptions(s => s.options)
  useEffect(() => void shareOptions(), [])
  return options
}

// What the account around the component may send at most.
const useCaps = (): ShareCaps => {
  const instance = useStore(s => s.instance)
  return limitsOf(instance).screen_share
}

// The quality choice: a preset, or a resolution and frame rate of one's own.
function ShareQuality({ caps }: { caps: ShareCaps }) {
  const options = useOptions()
  const change = useShareOptions(s => s.change)
  const target = shareTarget(options, caps)
  return (
    <Stack gap="md">
      <Choice
        label="Quality"
        value={options.preset}
        options={PRESET_CHOICES}
        onChange={preset => change({ preset })}
      />
      {options.preset === 'custom' && (
        <>
          <Choice
            label="Resolution"
            value={String(target.height)}
            options={offeredHeights(caps).map(h => ({ value: String(h), label: heightLabel(h) }))}
            onChange={height => change({ height: Number(height) as ShareHeight })}
          />
          <Choice
            label="Frame rate"
            value={String(target.fps)}
            options={offeredRates(caps).map(r => ({ value: String(r), label: `${r} FPS` }))}
            onChange={fps => change({ fps: Number(fps) as ShareRate })}
          />
        </>
      )}
      <p data-share-summary className="text-xs text-on-surface-variant">
        {targetLine(target)}
      </p>
    </Stack>
  )
}

// The question before a share starts, for the call that holds the media. Mounted once, beside
// the call's other prompts.
export function CallShareSetup() {
  const start = useShareSetup(s => s.start)
  const caps = useCaps()
  const options = useOptions()
  const change = useShareOptions(s => s.change)
  useEffect(() => () => useShareSetup.setState({ start: null }), [])
  if (!start) return null
  const audio = canShareAudio()
  const onClose = () => useShareSetup.setState({ start: null })
  const onShare = () => {
    onClose()
    start()
  }
  return (
    <Dialog title="Share your screen" size="sm" onClose={onClose}>
      <Stack gap="lg">
        <SettingNotes gap="md">
          <ShareQuality caps={caps} />
        </SettingNotes>
        <SettingSwitch
          label="Share audio"
          hint={
            audio
              ? 'Your browser lets you choose whether to include audio when you pick what to share.'
              : NO_SHARE_AUDIO
          }
          value={audio && options.audio}
          disabled={!audio}
          onChange={on => change({ audio: on })}
        />
        <SettingSwitch
          label="Share a preview image"
          hint="People in the call who are not watching see a small still picture of your share."
          value={options.preview}
          onChange={on => change({ preview: on })}
        />
        <Row gap="sm" justify="end" wrap>
          <Button variant="text" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="filled" icon={ScreenShare} data-share-start onClick={onShare}>
            Choose what to share
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

function ShareMenu({
  anchor,
  state,
  onStop,
  onChange,
  onClose,
}: {
  anchor: Anchor
  state: CallState
  onStop: () => void
  onChange: () => void
  onClose: () => void
}) {
  const caps = useCaps()
  return (
    <Anchored anchor={anchor} label="Screen share" size="list" sheetOn="touch" onClose={onClose}>
      <Surface tone="plain" pad="sm" gap="sm">
        <Stack gap="none">
          <ListRow
            icon={ScreenShareOff}
            tone="danger"
            label="Stop sharing"
            data-share-stop
            onClick={() => {
              onClose()
              onStop()
            }}
          />
          <ListRow
            icon={MonitorUp}
            label="Change what you share"
            data-share-change
            onClick={() => {
              onClose()
              onChange()
            }}
          />
        </Stack>
        <SettingNotes>
          <ShareQuality caps={caps} />
          {state.sharingAudio ? (
            <Row gap="xs" data-share-audio>
              <Volume2 size={14} aria-hidden className="shrink-0 text-on-surface-variant" />
              <span className="text-xs text-on-surface-variant">Sharing audio</span>
            </Row>
          ) : (
            state.audioNote && (
              <Row gap="xs" data-share-audio-note title={AUDIO_LEFT_OUT_WHY}>
                <VolumeOff size={14} aria-hidden className="shrink-0 text-on-surface-variant" />
                <span className="text-xs text-on-surface-variant">{AUDIO_LEFT_OUT}</span>
              </Row>
            )
          )}
        </SettingNotes>
      </Surface>
    </Anchored>
  )
}

// The share button of the call controls. Idle, it asks what to send first; while a share runs it
// opens the share's menu.
export function ShareControl({
  call,
  state,
  size,
  off,
}: {
  call: Call
  state: CallState
  size: 'lg' | 'bar'
  // Why the reader may not share here, when they may not.
  off: Label | null
}) {
  const button = useRef<HTMLButtonElement>(null)
  const setup = useShareSetup(s => s.start !== null)
  const [menu, setMenu] = useState<Anchor | null>(null)
  const sharing = state.sharing
  useEffect(() => {
    if (!sharing) setMenu(null)
  }, [sharing])
  if (!canShareScreen())
    return (
      <CallButton
        icon={ScreenShareOff}
        tone="idle"
        size={size}
        label={inShell() ? NO_SHARE_DESKTOP : NO_SHARE_BROWSER}
        aria-disabled
        data-share-unavailable
      />
    )
  return (
    <>
      <CallButton
        ref={button}
        icon={ScreenShare}
        tone={sharing ? 'on' : 'idle'}
        size={size}
        label={off ?? (sharing ? unnamed('Screen share options') : unnamed('Share screen'))}
        aria-haspopup={sharing ? 'menu' : 'dialog'}
        aria-expanded={sharing ? menu !== null : setup}
        disabled={off !== null}
        data-share-button
        onClick={() =>
          sharing
            ? setMenu({ el: button, side: 'top', align: 'center' })
            : useShareSetup.setState({ start: () => void call.toggleShare() })
        }
      />
      {menu && sharing && (
        <ShareMenu
          anchor={menu}
          state={state}
          onStop={() => void call.toggleShare()}
          onChange={() => void call.changeShare()}
          onClose={() => setMenu(null)}
        />
      )}
    </>
  )
}
