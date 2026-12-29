'use client'

import { useEffect, useId, useRef, useState, useSyncExternalStore } from 'react'
import { ChevronDown } from 'lucide-react'
import { useStore } from 'zustand'
import { deviceOptions, noDeviceList, type DeviceList } from '../lib/device_list'
import { deviceTitle, type DeviceKind, type VoiceDevices } from '../lib/voice_devices'
import { Button, IconButton, LinkButton, RadioRow } from './controls'
import { longPress } from './context_menu'
import { Covered } from './covered'
import { Row, Stack, Surface } from './layout'
import { SettingNotes } from './settings_fields'
import { Anchored, type Anchor } from './ui'

const heading = {
  audioinput: 'Microphone input',
  audiooutput: 'Speaker output',
  videoinput: 'Camera',
}

function DeviceGroup({
  devices,
  list,
  kind,
}: {
  devices: VoiceDevices
  list: DeviceList
  kind: DeviceKind
}) {
  const name = useId()
  const selected = useStore(devices.state, s => s.selected[kind])
  const pending = useStore(devices.state, s => s.pending[kind])
  const error = useStore(devices.state, s => s.errors[kind])
  const [asking, setAsking] = useState(false)
  const [accessError, setAccessError] = useState<string | null>(null)
  const request = useRef<AbortController | null>(null)
  useEffect(() => () => request.current?.abort(), [devices])
  const { hardware } = devices.survey
  const output = kind === 'audiooutput'
  const supported = !output || hardware.canRoute()
  const found = list.found.filter(d => d.kind === kind)
  const named = found.some(d => d.label)
  const options = supported ? deviceOptions(found, kind) : []
  const shown = pending ?? selected
  const missing = shown !== '' && !options.some(d => d.id === shown)
  const access = async () => {
    if (asking) return
    const attempt = new AbortController()
    request.current = attempt
    setAsking(true)
    setAccessError(null)
    try {
      if (kind === 'audiooutput') {
        const picked = await hardware.chooseOutput()
        if (attempt.signal.aborted || picked.kind !== 'audiooutput') return
        await devices.choose(kind, picked.deviceId)
      } else {
        await devices.survey.allow(kind)
      }
    } catch (e) {
      if (!attempt.signal.aborted && !(e instanceof DOMException && e.name === 'AbortError'))
        setAccessError(
          output
            ? 'Couldn’t choose speakers. Check your sound settings and try again.'
            : `Allow ${deviceTitle[kind].toLowerCase()} access to see device names.`
        )
    } finally {
      if (!attempt.signal.aborted) setAsking(false)
    }
  }
  const choose = (id: string) => {
    request.current?.abort()
    setAsking(false)
    setAccessError(null)
    void devices.choose(kind, id)
  }
  const showAccess = output ? supported && hardware.canChooseOutput() : !named
  return (
    <Stack gap="none">
      <SettingNotes>
        <h3 id={name} className="text-sm font-medium text-on-surface">
          {heading[kind]}
        </h3>
      </SettingNotes>
      <Stack
        gap="none"
        role="radiogroup"
        aria-labelledby={name}
        aria-busy={pending !== undefined}
        data-call-device={kind}
      >
        <RadioRow
          name={name}
          checked={shown === ''}
          label="System default"
          onChange={() => choose('')}
          line={!supported ? 'Change speakers in your system sound settings.' : undefined}
        />
        {options.map(option => (
          <RadioRow
            key={option.id}
            name={name}
            checked={shown === option.id}
            label={
              <Covered what="value">
                <bdi>{option.label}</bdi>
              </Covered>
            }
            onChange={() => choose(option.id)}
          />
        ))}
        {missing && (
          <RadioRow
            name={name}
            checked
            disabled
            label={list.status === 'loading' ? 'Saved device' : 'Saved device not listed'}
            line="Reconnect it or choose another device."
            onChange={() => {}}
          />
        )}
      </Stack>
      {(error ||
        accessError ||
        showAccess ||
        asking ||
        pending !== undefined ||
        (output && supported && options.length === 0 && list.status === 'ready')) && (
        <SettingNotes gap="2xs">
          {output &&
            supported &&
            options.length === 0 &&
            list.status === 'ready' &&
            !showAccess && (
              <p className="text-xs text-on-surface-variant">
                No other speakers listed. Microphone access may reveal more devices.
              </p>
            )}
          {showAccess && (
            <LinkButton
              size="sm"
              place="self-start"
              disabled={asking}
              onClick={() => void access()}
            >
              {output
                ? 'Choose other speakers'
                : kind === 'audioinput'
                  ? 'Allow microphone access'
                  : 'Allow camera access'}
            </LinkButton>
          )}
          {(asking || pending !== undefined) && (
            <p role="status" className="text-xs text-on-surface-variant">
              {asking ? 'Waiting for access…' : 'Switching device…'}
            </p>
          )}
          {(error || accessError) && (
            <p role="alert" className="text-xs text-error">
              {error ?? accessError}
            </p>
          )}
          {error && supported && (
            <LinkButton
              size="sm"
              place="self-start"
              onClick={() => choose(devices.retryChoice(kind))}
            >
              Retry
            </LinkButton>
          )}
        </SettingNotes>
      )}
    </Stack>
  )
}

const audio = ['audioinput', 'audiooutput'] as const
const all = [...audio, 'videoinput'] as const

export function DeviceLists({
  devices,
  camera = true,
  first = 'audioinput',
}: {
  devices: VoiceDevices
  camera?: boolean
  first?: DeviceKind
}) {
  const { survey } = devices
  const list = useSyncExternalStore(survey.subscribe, survey.get, noDeviceList)
  const unsaved = useStore(devices.state, s => s.unsaved)
  const order = [...(camera ? all : audio)].sort(
    (a, b) => Number(b === first) - Number(a === first)
  )
  return (
    <Stack gap="xs" data-call-devices>
      {order.map(kind => (
        <DeviceGroup key={kind} kind={kind} devices={devices} list={list} />
      ))}
      {list.status !== 'ready' && (
        <SettingNotes>
          {list.status === 'loading' ? (
            <p role="status" className="text-xs text-on-surface-variant">
              Looking for devices…
            </p>
          ) : (
            <Row gap="sm" wrap>
              <p role="alert" className="text-xs text-error">
                Couldn’t refresh devices.
              </p>
              <LinkButton size="sm" onClick={survey.refresh}>
                Retry
              </LinkButton>
            </Row>
          )}
        </SettingNotes>
      )}
      {unsaved && (
        <SettingNotes>
          <p role="alert" className="text-xs text-error">
            Couldn’t save your devices. This choice lasts until you reload.
          </p>
        </SettingNotes>
      )}
    </Stack>
  )
}

interface Menu {
  anchor: Anchor
  first: DeviceKind
}

export function useDeviceMenu(devices: VoiceDevices, camera: boolean) {
  const button = useRef<HTMLButtonElement>(null)
  const [menu, setMenu] = useState<Menu | null>(null)
  const errors = useStore(devices.state, s => s.errors)
  const label = camera ? 'Microphone, speakers and camera' : 'Microphone and speakers'
  const close = () => setMenu(null)
  const show = () =>
    setMenu({ anchor: { el: button, side: 'top', align: 'center' }, first: 'audioinput' })
  const secondary = (first: DeviceKind) =>
    longPress((x, y) => setMenu({ anchor: { point: { x, y }, from: button.current }, first }))
  const problem = errors.audioinput ?? errors.audiooutput ?? (camera ? errors.videoinput : null)
  return {
    secondary,
    arrow: (
      <IconButton
        ref={button}
        icon={ChevronDown}
        label={label}
        aria-haspopup="dialog"
        aria-expanded={menu !== null}
        onClick={menu ? close : show}
        onKeyDown={e => {
          if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
          e.preventDefault()
          show()
        }}
        {...secondary('audioinput')}
      />
    ),
    panel: menu && (
      <Anchored
        anchor={menu.anchor}
        label={label}
        size="card"
        sheetOn="touch"
        scroll
        isolated
        raised
        onClose={close}
      >
        <Surface pad="2xs" tone="plain" place="shrink-0">
          <DeviceLists devices={devices} camera={camera} first={menu.first} />
          <SettingNotes>
            <Button variant="tonal" place="self-end" onClick={close}>
              Done
            </Button>
          </SettingNotes>
        </Surface>
      </Anchored>
    ),
    notice:
      !menu && problem ? (
        <Row gap="xs" wrap>
          <p role="status" className="text-xs text-on-surface">
            {problem}
          </p>
          <Button variant="tonal" onClick={show}>
            Choose devices
          </Button>
        </Row>
      ) : null,
  }
}
