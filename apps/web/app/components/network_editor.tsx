'use client'

import { useRef, useState } from 'react'
import { shellInfo } from '../lib/platform'
import {
  network,
  newHop,
  settingsError,
  usesChain,
  type NetworkState,
  type ProxySettings,
} from '../lib/platform/network'
import { Button, Select, TextField } from './controls'
import { Row, Stack } from './layout'
import { Loaded, useRequest } from './loaded'
import { ProxyExceptions } from './network_exceptions'
import { ProxyChain } from './network_hops'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { PageHeading, PageRow } from './settings_page'
import { useUnsaved } from './unsaved'
import { longPress } from './context_menu'
import { networkMenu } from './network_banner'

export function DeviceProxy() {
  const load = useRequest(() => network.state(), [])
  return (
    <Loaded load={load} what="network settings">
      {state =>
        state.settings ? (
          <NetworkEditor state={state} initial={state.settings} />
        ) : (
          <PageRow id="user_device_proxy">
            <SettingNotes>
              <p role="alert" className="text-sm text-error">
                {state.held === 'newer'
                  ? 'These proxy settings came from a newer version of the app. Traffic is on hold.'
                  : "Proxy settings can't be read. Traffic is on hold."}
              </p>
            </SettingNotes>
          </PageRow>
        )
      }
    </Loaded>
  )
}

const unavailable = () => {
  switch (shellInfo()?.os) {
    case 'macos':
      return "This macOS version can't use a proxy in the app. Update to macOS 14 or later."
    case 'ios':
      return "This iOS version can't use a proxy in the app. Update to iOS 17 or later."
    default:
      return "This Android WebView can't use a proxy. Update Android System WebView."
  }
}

export function NetworkEditor({ state, initial }: { state: NetworkState; initial: ProxySettings }) {
  const [saved, setSaved] = useState(initial)
  const [draft, setDraft] = useState(initial)
  const [saving, setSaving] = useState(false)
  const [secretEdited, setSecretEdited] = useState(false)
  const [error, setError] = useState<string | null>(null)
  // Password fields stay uncontrolled. Only the save command reads them.
  const fields = useRef(new Map<string, HTMLInputElement>())
  const dirty = secretEdited || JSON.stringify(saved) !== JSON.stringify(draft)
  const invalid = settingsError(draft)
  const windows = shellInfo()?.os === 'windows'
  const reset = (next = saved) => {
    for (const field of fields.current.values()) field.value = ''
    setSecretEdited(false)
    setError(null)
    setDraft(next)
  }
  const apply = async (pause?: boolean) => {
    if (saving) return
    setSaving(true)
    setError(null)
    try {
      const next =
        pause === undefined
          ? await network.save(draft, id => fields.current.get(id)?.value)
          : await network.pause(pause)
      if (next.settings) {
        setSaved(next.settings)
        if (pause !== undefined && dirty) setDraft({ ...draft, paused: pause })
        else reset(next.settings)
      }
    } catch (problem) {
      setError(typeof problem === 'string' ? problem : 'Network settings could not be saved.')
    } finally {
      setSaving(false)
    }
  }
  const inPage = useUnsaved({
    dirty,
    valid: invalid === null,
    saving,
    save: () => void apply(),
    reset: () => reset(),
  })
  const change = (patch: Partial<ProxySettings>) => {
    setError(null)
    const next = { ...draft, ...patch }
    if (usesChain(next) && !next.chain.length && !patch.chain) next.chain = [newHop()]
    setDraft(next)
  }
  return (
    <Stack gap="xl" inert={saving} aria-busy={saving}>
      <PageRow id="user_device_proxy">
        <SettingNotes gap="md">
          <Row gap="sm" justify="between" wrap>
            <span className="text-sm" role="status" {...longPress(networkMenu)}>
              {saved.paused
                ? 'All traffic is on hold.'
                : 'Applies to every account on this device.'}
            </span>
            <Button
              disabled={state.systemOnly && !saved.paused}
              onClick={() => void apply(!saved.paused)}
            >
              {saved.paused ? 'Resume' : 'Hold all traffic now'}
            </Button>
          </Row>
          {state.systemOnly && (
            <p className="text-sm text-on-surface-variant">
              {unavailable()}{' '}
              {shellInfo()?.os === 'macos'
                ? 'Not available on this version of macOS'
                : shellInfo()?.os === 'ios'
                  ? 'Not available on this version of iOS'
                  : 'Not available with this Android System WebView'}
            </p>
          )}
          {shellInfo()?.os === 'android' &&
            !state.systemOnly &&
            (state.androidShared ||
              draft.mode !== 'direct' ||
              draft.rules.some(rule => rule.use !== 'direct')) && (
              <p className="text-sm text-on-surface-variant">
                Other apps on this phone can reach your proxy through this app while it runs.
              </p>
            )}
          {windows && (
            <p className="text-sm text-on-surface-variant">
              Saving restarts the app to apply this proxy.
            </p>
          )}
          <Select
            label="Mode"
            value={draft.mode}
            onChange={e => {
              const mode = e.target.value as ProxySettings['mode']
              change({
                mode,
                pac: mode === 'pac' ? draft.pac : null,
                ...(state.systemOnly ? { rules: [], paused: false } : {}),
              })
            }}
          >
            <option value="direct">No proxy</option>
            <option value="system">Use the system's settings</option>
            <option value="pac" disabled={state.systemOnly}>
              Use a PAC file
            </option>
            <option value="chain" disabled={state.systemOnly}>
              Use my proxy chain
            </option>
          </Select>
          {draft.mode === 'pac' && (
            <TextField
              label="PAC file address"
              value={draft.pac ?? ''}
              type="url"
              autoComplete="off"
              spellCheck={false}
              onChange={e => change({ pac: e.target.value.trim() })}
            />
          )}
          {(draft.mode === 'pac' || draft.mode === 'system') && (
            <p className="text-sm text-on-surface-variant">
              Calls go through the relay for each account's instance.
            </p>
          )}
          {dirty && (
            <p className="text-sm text-on-surface-variant">
              Changing routes can end active calls and transfers and reload the app.
            </p>
          )}
        </SettingNotes>
      </PageRow>
      {!state.systemOnly && (
        <Stack gap="xs">
          <PageHeading>My proxy chain</PageHeading>
          <ProxyChain
            chain={draft.chain}
            update={chain => change({ chain })}
            password={(id, field) => {
              if (field) fields.current.set(id, field)
              else fields.current.delete(id)
            }}
            onSecret={() => setSecretEdited(true)}
          />
        </Stack>
      )}
      <PageRow id="user_proxy_rules">
        <Stack gap="sm">
          <PageHeading>Exceptions</PageHeading>
          {state.systemOnly ? (
            <SettingNotes>
              <p className="text-sm">Set exceptions in your system settings.</p>
            </SettingNotes>
          ) : (
            <ProxyExceptions rules={draft.rules} update={rules => change({ rules })} />
          )}
        </Stack>
      </PageRow>
      <SettingSwitch
        label="Link previews through this proxy"
        value={draft.previewsThroughProxy}
        onChange={previewsThroughProxy => change({ previewsThroughProxy })}
        hint="Your proxy fetches link previews for the server this app hosts. It may reach addresses on the proxy's own network."
      />
      {(error || invalid || (!inPage && dirty)) && (
        <SettingNotes>
          {(error || invalid) && (
            <p className="text-sm text-error" role="alert">
              {error ?? invalid}
            </p>
          )}
          {!inPage && dirty && (
            <Row gap="sm" wrap>
              <Button onClick={() => reset()}>Reset</Button>
              <Button variant="filled" disabled={!!invalid} onClick={() => void apply()}>
                Save changes
              </Button>
            </Row>
          )}
        </SettingNotes>
      )}
    </Stack>
  )
}
