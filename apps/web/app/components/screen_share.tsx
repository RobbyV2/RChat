'use client'
import { useEffect, useRef, useState } from 'react'
import { MonitorUp, ScreenShare, ScreenShareOff, Volume2, VolumeOff } from 'lucide-react'
import type { Call, CallState } from '../lib/place/call'
import { useCaptureDevices } from '../lib/capture_devices'
import { unnamed, type Label } from '../lib/names'
import { limitsOf } from '../lib/instance_limits'
import { nativeAudio } from '../lib/platform'
import { inShell, mobileOs } from '../lib/platform/desktop'
import { AUDIO_LEFT_OUT, canShareAudio, canShareScreen } from '../lib/screen'
import {
  heightLabel,
  offeredHeights,
  offeredRates,
  PRESET_CHOICES,
  shareTarget,
  SOURCE_CHOICES,
  targetLine,
  type ShareCaps,
  type ShareHeight,
  type ShareRate,
} from '../lib/screen_options'
import { shareOptions, useShareOptions, useShareSetup } from '../lib/screen_share'
import { useStore } from '../lib/store'
import { Button, CallButton, ListRow } from './controls'
import { Row, Stack, Surface } from './layout'
import { Choice, SettingNotes, SettingSwitch } from './settings_fields'
import { Anchored, Dialog, DialogActions, type Anchor } from './ui'

// The screen share controls of a call: what to send before a share starts, and the share
// button's menu while one runs.

export const NO_SHARE_BROWSER = "Screen sharing isn't available in this browser"
export const NO_SHARE_DESKTOP = "Screen sharing isn't available on this desktop"
export const NO_SHARE_DEVICE = "Screen sharing isn't available on this device"
export const NO_SHARE_AUDIO = "Share audio isn't available in this browser"
const NO_SHARE_AUDIO_DEVICE = "Share audio isn't available on this device"
const DEVICE_AUDIO = 'A capture device shares its picture only.'
const AUDIO_LEFT_OUT_WHY =
  'Sharing system sound could send people’s voices back to them. Share a tab to include its audio.'
const AUDIO_LEFT_OUT_APP = 'Sharing system sound could send people’s voices back to them.'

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

// The capture device of a share: one of the cameras and capture cards the browser lists.
function DeviceChoice({ device }: { device: ReturnType<typeof useCaptureDevices> }) {
  const options = useOptions()
  const change = useShareOptions(s => s.change)
  const { devices, named, asked, allow } = device
  const ask = !named && !asked && (
    <Row gap="sm">
      <Button variant="tonal" data-share-allow onClick={() => void allow()}>
        Allow camera access
      </Button>
    </Row>
  )
  if (!devices.length)
    return (
      <Stack gap="sm" data-share-devices="none">
        <p className="text-xs text-on-surface-variant">
          {asked
            ? 'No cameras or capture cards found.'
            : 'Allow camera access to see your cameras and capture cards.'}
        </p>
        {ask}
      </Stack>
    )
  const chosen = devices.some(d => d.id === options.device) ? options.device : devices[0].id
  return (
    <Stack gap="sm" data-share-devices={named ? 'named' : 'unnamed'}>
      <Choice
        label="Device"
        value={chosen ?? undefined}
        options={devices.map(d => ({ value: d.id, label: d.label }))}
        onChange={id => change({ device: id })}
      />
      {ask}
    </Stack>
  )
}

// The question before a share starts or changes, for the call that holds the media: what to
// capture and how. Mounted once, beside the call's other prompts.
export function CallShareSetup() {
  const start = useShareSetup(s => s.start)
  const caps = useCaps()
  const options = useOptions()
  const change = useShareOptions(s => s.change)
  const onDevice = options.source === 'device'
  const device = useCaptureDevices(start !== null && onDevice)
  const [native, setNative] = useState(nativeAudio().offer())
  const [audioApp, setAudioApp] = useState<string | null>(null)
  useEffect(() => () => useShareSetup.setState({ start: null }), [])
  useEffect(() => {
    if (!start) return
    let open = true
    setAudioApp(null)
    void nativeAudio()
      .probe()
      .then(offer => {
        if (open) setNative(offer)
      })
    return () => {
      open = false
    }
  }, [start])
  if (!start) return null
  const audio = canShareAudio() && !onDevice
  const onClose = () => useShareSetup.setState({ start: null })
  const onShare = () => {
    const listed = device.devices
    if (onDevice && listed.length && !listed.some(d => d.id === options.device))
      change({ device: listed[0].id })
    if (!onDevice && native.apps !== null) change({ audio: audioApp !== null })
    useShareSetup.setState({ start: null, audioApp: audio ? audioApp : null })
    start()
  }
  return (
    <Dialog title="Share your screen" size="sm" onClose={onClose}>
      <Stack gap="lg">
        <SettingNotes gap="md">
          <Choice
            label="Share"
            value={options.source}
            options={SOURCE_CHOICES.filter(c => c.value !== 'window' || !mobileOs())}
            onChange={source => change({ source })}
          />
          {onDevice && <DeviceChoice device={device} />}
        </SettingNotes>
        <SettingNotes gap="md">
          <ShareQuality caps={caps} />
        </SettingNotes>
        {!onDevice && native.apps?.length ? (
          <Choice
            label="Share audio"
            value={audioApp ?? ''}
            options={[
              { value: '', label: 'No audio' },
              ...native.apps.map(app => ({ value: app.id, label: app.label })),
            ]}
            onChange={id => setAudioApp(id || null)}
          />
        ) : (
          <SettingSwitch
            label="Share audio"
            hint={
              onDevice
                ? DEVICE_AUDIO
                : native.apps
                  ? 'Open an app that plays sound, then reopen this picker.'
                  : native.system
                    ? "Shares your computer's sound, without this app's."
                    : audio
                      ? 'Choose whether to include audio when you pick what to share.'
                      : inShell()
                        ? NO_SHARE_AUDIO_DEVICE
                        : NO_SHARE_AUDIO
            }
            value={audio && options.audio}
            disabled={!audio}
            onChange={on => change({ audio: on })}
          />
        )}
        <SettingSwitch
          label="Share a preview image"
          hint="People in the call who are not watching see a small still picture of your share."
          value={options.preview}
          onChange={on => change({ preview: on })}
        />
        <DialogActions onCancel={onClose} wrap>
          <Button variant="filled" icon={ScreenShare} data-share-start onClick={onShare}>
            {onDevice ? 'Share' : 'Choose what to share'}
          </Button>
        </DialogActions>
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
              <Row
                gap="xs"
                data-share-audio-note
                title={inShell() ? AUDIO_LEFT_OUT_APP : AUDIO_LEFT_OUT_WHY}
              >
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
        label={mobileOs() ? NO_SHARE_DEVICE : inShell() ? NO_SHARE_DESKTOP : NO_SHARE_BROWSER}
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
          onChange={() => useShareSetup.setState({ start: () => void call.changeShare() })}
          onClose={() => setMenu(null)}
        />
      )}
    </>
  )
}
