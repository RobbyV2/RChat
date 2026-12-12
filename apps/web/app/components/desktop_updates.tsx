'use client'

import { ExternalLink } from 'lucide-react'
import { useEffect, useState } from 'react'
import {
  downloadProgress,
  latestUpdate,
  releaseNotes,
  updateChoice,
  type UpdateAction,
  type UpdateStatus,
} from '../lib/desktop_updates'
import { desktopInfo, shell, shellError, watchUpdates, type ShellSettings } from '../lib/platform/desktop'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { SettingNotes, SettingRow, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

const note = 'text-xs text-on-surface-variant'

function Progress({ state }: { state: Extract<UpdateStatus, { phase: 'downloading' }> }) {
  const { text, percent } = downloadProgress(state)
  return (
    <Stack gap="xs">
      {percent !== null && (
        <progress
          aria-label="Update download"
          aria-valuetext={text}
          value={percent}
          max={100}
          className="w-full accent-primary"
        />
      )}
      <span className="text-xs text-on-surface-variant tabular-nums">{text}</span>
    </Stack>
  )
}

export function DesktopUpdates({
  initial,
  settings,
  saving,
  save,
}: {
  initial: UpdateStatus
  settings: ShellSettings
  saving: boolean
  save: (next: ShellSettings) => void
}) {
  const [state, setState] = useState(initial)
  const [problem, setProblem] = useState<string | null>(null)
  const [pending, setPending] = useState<number | null>(null)
  const accept = (next: UpdateStatus) => setState(current => latestUpdate(current, next))
  const failed = (e: unknown) => setProblem(shellError(e))
  useEffect(() => watchUpdates(accept, failed), [])
  const run = (action: UpdateAction) => {
    setProblem(null)
    setPending(state.token)
    void shell.update(state.token, action).then(accept, e => {
      failed(e)
      void shell.updateStatus().then(accept, failed)
    }).finally(() => setPending(t => t === state.token ? null : t))
  }
  const { title, label, action } = updateChoice(state)
  const disabled = pending === state.token || saving
  const offer = 'offer' in state ? state.offer : null
  const error = problem ?? ('error' in state ? state.error : null)
  const canChange = ['idle', 'current', 'available'].includes(state.phase)
  const checked = state.checkedAt && new Date(state.checkedAt * 1000)
  return (
    <section>
      <p className={sectionCls}>Updates</p>
      <SettingRow
        title={<span role="status" className="break-words">{title}</span>}
        line={
          <>
            Version {desktopInfo()?.version} · {state.channel === 'weekly' ? 'Weekly' : 'Stable'}
            {checked ? (
              <> · Last checked <time dateTime={checked.toISOString()}>{checked.toLocaleString()}</time></>
            ) : null}
          </>
        }
        control={
          <Stack gap="sm">
            {state.phase === 'unavailable' && <p className={note}>{state.reason}</p>}
            {state.phase === 'downloading' && <Progress state={state} />}
            {state.phase === 'available' && (
              <p className={note}>You can keep using the app while it downloads from GitHub.</p>
            )}
            {state.phase === 'ready' && (
              <p className={note}>
                Restarting ends calls and briefly disconnects anyone using a server on this computer.
                The download stays here until you quit.
              </p>
            )}
            {error && <p role="alert" className="text-xs text-error">{error}</p>}
            {action && (
              <Row gap="sm" wrap>
                <Button
                  variant={action === 'install' || action === 'download' ? 'filled' : 'tonal'}
                  size="md"
                  disabled={disabled}
                  onClick={() => run(action)}
                >
                  {label}
                </Button>
                {offer && (
                  <Button icon={ExternalLink} onClick={() => void shell.openExternal(releaseNotes(offer)).catch(failed)}>
                    Release notes
                  </Button>
                )}
                {(state.phase === 'ready' || state.phase === 'available') && (
                  <Button disabled={disabled} onClick={() => run('discard')}>
                    {state.phase === 'ready' ? 'Discard download' : 'Dismiss'}
                  </Button>
                )}
              </Row>
            )}
          </Stack>
        }
      />
      {state.phase !== 'unavailable' && (
        <>
          <SettingSwitch
            label="Check for updates on start"
            hint="Checks GitHub when the app opens. You choose when to download and restart."
            disabled={saving}
            value={settings.auto_update}
            onChange={auto_update => save({ ...settings, auto_update })}
          />
          <SettingSwitch
            label="Weekly builds"
            hint="Try new changes earlier. Weekly builds may be less stable."
            disabled={saving || !canChange}
            value={settings.channel === 'weekly'}
            onChange={weekly => save({ ...settings, channel: weekly ? 'weekly' : 'stable' })}
          />
          {(state.phase === 'ready' || settings.channel === 'weekly') && (
            <SettingNotes>
              <p className={note}>
                {state.phase === 'ready'
                  ? 'Install or discard the download to switch channels.'
                  : 'Switching back to stable waits for a newer stable release.'}
              </p>
            </SettingNotes>
          )}
        </>
      )}
    </section>
  )
}
