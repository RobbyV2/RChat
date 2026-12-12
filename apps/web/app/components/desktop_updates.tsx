'use client'

import { ArrowDownToLine, CircleAlert, ExternalLink, RefreshCw, ShieldCheck } from 'lucide-react'
import { useState, useSyncExternalStore } from 'react'
import {
  downloadProgress,
  releaseNotes,
  titleBarUpdate,
  updateChoice,
  type UpdateAction,
  type UpdateStatus,
} from '../lib/desktop_updates'
import { notAName } from '../lib/label'
import { desktopInfo, shell, shellError, type ShellSettings } from '../lib/platform/desktop'
import { updates, type UpdateView } from '../lib/platform/update_feed'
import { Button, WindowButton } from './controls'
import { Row, Stack } from './layout'
import { SettingNotes, SettingRow, SettingSwitch } from './settings_fields'
import { Dialog, FieldError, sectionCls } from './ui'

const note = 'text-xs text-on-surface-variant'
const useUpdates = () => useSyncExternalStore(updates.subscribe, updates.read, updates.server)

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

const icons = {
  download: ArrowDownToLine,
  progress: ArrowDownToLine,
  verify: ShieldCheck,
  restart: RefreshCw,
  retry: CircleAlert,
}

// The button keeps its width as a download progresses. It only opens details, so a
// click or key press can never turn into an install if verification finishes meanwhile.
export function UpdateButton() {
  const { state, open } = useUpdates()
  if (!state) return null
  const kind = titleBarUpdate(state)
  if (!kind) return null
  const Icon = icons[kind]
  const percent = state.phase === 'downloading' ? downloadProgress(state).percent : null
  const title = updateChoice(state).title
  return (
    <WindowButton
      kind="bar"
      label={notAName(percent === null ? `Updates. ${title}` : `Update download at ${percent}%`)}
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={updates.show}
    >
      {percent === null ? (
        <Icon size={16} aria-hidden className="pointer-events-none text-primary" />
      ) : (
        <span className="pointer-events-none text-xs text-primary tabular-nums">{percent}%</span>
      )}
    </WindowButton>
  )
}

function Details({ view, saving = false }: { view: UpdateView; saving?: boolean }) {
  const { state, pending, problem } = view
  const [linkError, setLinkError] = useState<string | null>(null)
  if (!state) {
    return (
      <SettingRow
        title={problem ? 'Couldn’t read update status' : 'Reading update status…'}
        control={
          problem && (
            <Stack gap="sm">
              <FieldError message={problem} />
              <Button place="self-start" onClick={updates.retry}>
                Try again
              </Button>
            </Stack>
          )
        }
      />
    )
  }
  const { title, label, action } = updateChoice(state)
  const disabled = pending === state.token || saving
  const offer = 'offer' in state ? state.offer : null
  const error = problem ?? ('error' in state ? state.error : null) ?? linkError
  const checked = state.checkedAt === null ? null : new Date(state.checkedAt * 1000)
  const run = (action: UpdateAction) => {
    setLinkError(null)
    void updates.run(state.token, action)
  }
  return (
    <SettingRow
      title={
        <span role="status" className="break-words">
          {title}
        </span>
      }
      line={
        <>
          Version {desktopInfo()?.version} · {state.channel === 'weekly' ? 'Weekly' : 'Stable'}
          {checked && (
            <>
              {' '}
              · Last checked{' '}
              <time dateTime={checked.toISOString()}>{checked.toLocaleString()}</time>
            </>
          )}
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
          {error && <FieldError message={error} />}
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
                <Button
                  icon={ExternalLink}
                  onClick={() => {
                    setLinkError(null)
                    void shell
                      .openExternal(releaseNotes(offer))
                      .catch(e => setLinkError(shellError(e)))
                  }}
                >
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
  )
}

export function UpdateDialog() {
  const view = useUpdates()
  if (!view.open) return null
  return (
    <Dialog title="Updates" onClose={updates.close} layer="confirm" compact>
      <Details view={view} />
    </Dialog>
  )
}

export function DesktopUpdates({
  settings,
  saving,
  save,
}: {
  settings: ShellSettings
  saving: boolean
  save: (next: ShellSettings) => void
}) {
  const view = useUpdates()
  const { state } = view
  const canChange = state && ['idle', 'current', 'available'].includes(state.phase)
  return (
    <section>
      <p className={sectionCls}>Updates</p>
      <Details view={view} saving={saving} />
      {state && state.phase !== 'unavailable' && (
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
