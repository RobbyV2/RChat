'use client'

import { useUnsaved } from './unsaved'
import { useId, useState } from 'react'
import { JOIN_CHOICES, ROOM_PASSWORD_MIN, joinSwitch, type JoinMode } from '../lib/join_modes'
import { useAccount } from '../lib/client/react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { joining as joiningFeature, type Joining } from '../lib/place/joining'
import type { Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { NameInput } from './name'
import { SettingSwitch } from './settings_fields'
import { CopyButton } from './share_code'
import { FieldError, fieldCls, sectionCls } from './ui'

const LET_IN_LABEL = 'Let in people I don’t know'
const LET_IN_LINE =
  'When someone comes with the server link, this device lets them in while you are online.'
const INVITES_LABEL = 'Members can invite people'
const INVITES_LINE = 'Everyone here can make invite links of their own.'
const INVITES_PASSWORD =
  'Everyone here can make invite links. People with an invite skip the password.'
const LIST_LABEL = 'List in server search'
const LIST_HOSTED = 'People signed in here find it when they join a server.'
const LIST_P2P = 'Your devices list it in this site’s server search while they let people in.'

// How people join a server or a room: the four modes, a password for `password`, the link
// people join with, whether server search lists it, and on P2P whether this account's devices
// let them in.
export function JoinModeField({ place }: { place: Place }) {
  const here = featureAt(joiningFeature, place)
  if (isUnsupported(here)) return null
  return <Field joining={here} />
}

function Field({ joining }: { joining: Joining }) {
  const state = useLive(joining.state)
  const streamer = useStore(s => s.streamer)
  const store = useAccount().store
  const name = useId()
  const [picked, setPicked] = useState<JoinMode | null>(null)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [listing, setListing] = useState(false)
  const mode = picked ?? state.mode
  const asksPassword = mode === 'password' && (!state.hasPassword || state.mode !== 'password')
  const dirty = mode !== state.mode || (mode === 'password' && password !== '')
  const short = password !== '' && password.length < ROOM_PASSWORD_MIN
  const go = async () => {
    setBusy(true)
    setError(null)
    const refused = await joining.set(mode, password === '' ? undefined : password)
    setBusy(false)
    if (refused) setError(refused)
    else {
      setPicked(null)
      setPassword('')
    }
  }
  // A switch that ends the invites made so far asks first.
  const save = () =>
    joinSwitch(state.mode, mode).revokeCodes
      ? store.getState().askConfirm({
          title: 'Change Who Can Join',
          body: 'Invites made so far stop working. Members stay.',
          confirm: 'Change',
          action: () => void go(),
        })
      : void go()
  const reset = () => {
    setPicked(null)
    setPassword('')
    setError(null)
  }
  const inPage = useUnsaved({
    dirty: state.ready && state.canSet && dirty,
    valid: !short && !(asksPassword && password === ''),
    saving: busy,
    save,
    reset,
  })
  if (!state.ready) return null
  return (
    <Stack gap="md" data-join-mode={state.mode}>
      <p className={sectionCls}>Who can join</p>
      <Stack as="fieldset" gap="sm" disabled={!state.canSet || busy}>
        <legend className="sr-only">Who can join</legend>
        {JOIN_CHOICES.map(c => (
          <label key={c.value} className="flex cursor-pointer text-sm">
            <Row as="span" gap="sm" align="start">
              <input
                type="radio"
                name={name}
                checked={mode === c.value}
                onChange={() => setPicked(c.value)}
                className="accent-primary"
              />
              <Stack as="span" gap="3xs">
                <span className="text-on-surface">{c.label}</span>
                <span className="text-xs text-on-surface-variant">
                  {state.side === 'hosted' ? c.hosted : c.p2p}
                </span>
              </Stack>
            </Row>
          </label>
        ))}
      </Stack>
      {state.canSet && mode === 'password' && (
        <Stack as="label" gap="2xs">
          <span className="text-xs text-on-surface-variant">
            {asksPassword ? 'Password' : 'New password (leave empty to keep it)'}
          </span>
          <NameInput
            type={streamer ? 'password' : 'text'}
            value={password}
            onChange={e => setPassword(e.target.value)}
            autoComplete="new-password"
            placeholder={`At least ${ROOM_PASSWORD_MIN} characters`}
            className={`${fieldCls} w-full`}
          />
        </Stack>
      )}
      {state.canSet ? (
        !inPage && (
          <Row gap="sm" wrap>
            <Button
              variant="filled"
              size="md"
              disabled={!dirty || busy || short || (asksPassword && password === '')}
              onClick={save}
            >
              {busy ? 'Saving…' : 'Save'}
            </Button>
          </Row>
        )
      ) : (
        <p className="text-xs text-on-surface-variant">
          Only members with Manage server can change this.
        </p>
      )}
      <FieldError message={error} />
      {state.everyoneInvites !== null && (
        <SettingSwitch
          label={INVITES_LABEL}
          hint={state.mode === 'password' ? INVITES_PASSWORD : INVITES_LINE}
          value={state.everyoneInvites}
          disabled={listing || busy}
          onChange={async on => {
            setListing(true)
            setError(null)
            const refused = await joining.setEveryoneInvites(on)
            setListing(false)
            if (refused) setError(refused)
          }}
        />
      )}
      {state.canList && mode === state.mode && (
        <SettingSwitch
          label={LIST_LABEL}
          hint={state.side === 'hosted' ? LIST_HOSTED : LIST_P2P}
          value={state.listed}
          disabled={listing || busy}
          onChange={async on => {
            setListing(true)
            setError(null)
            const refused = await joining.setListed(on)
            setListing(false)
            if (refused) setError(refused)
          }}
        />
      )}
      {state.link && (
        <Stack gap="2xs">
          <span className="text-xs text-on-surface-variant">Server link</span>
          <Row gap="2xs">
            <NameInput
              readOnly
              value={state.link}
              aria-label="Server link"
              data-server-link
              onFocus={e => e.currentTarget.select()}
              className={`${fieldCls} w-full font-mono text-xs`}
            />
            <CopyButton text={state.link} label="Copy server link" />
          </Row>
        </Stack>
      )}
      {state.letIn !== null && (
        <SettingSwitch
          label={LET_IN_LABEL}
          hint={LET_IN_LINE}
          value={state.letIn === 'auto' ? state.letsInByDefault : state.letIn === 'on'}
          onChange={on => joining.setLetIn(on ? 'on' : 'off')}
        />
      )}
    </Stack>
  )
}
