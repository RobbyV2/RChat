'use client'

import { useEffect, useRef, useState } from 'react'
import { loginChoice, removalFor } from '../lib/desktop_choices'
import { notAName } from '../lib/label'
import {
  desktopInfo,
  inShell,
  shell,
  shellError,
  watchTray,
  type ShellSettings,
  type TrayPreferences,
} from '../lib/platform/desktop'
import { CapturePrograms } from './capture_programs'
import { Button, CheckRow } from './controls'
import { DesktopUpdates } from './desktop_updates'
import { Stack } from './layout'
import { Loaded, useRequest } from './loaded'
import { SettingNotes, SettingRow, SettingSwitch } from './settings_fields'
import { PageRow } from './settings_page'
import { FieldError, sectionCls } from './ui'

// A managed or unavailable system entry should never block other desktop preferences.
const systemChoice = async (read: () => Promise<boolean | null>) => {
  try {
    return { on: await read(), error: null }
  } catch (e) {
    return { on: null, error: shellError(e) }
  }
}

const preferences = async () => {
  const [saved, login, menu, installation] = await Promise.all([
    shell.settings(),
    systemChoice(shell.autostart),
    systemChoice(() =>
      desktopInfo()?.os === 'linux' ? shell.appImageMenu() : Promise.resolve(null)
    ),
    shell.installation(),
  ])
  const settings = { ...saved, boot: { ...saved.boot, on: login.on === true } }
  return { settings, login, menu, installation }
}

type Area = 'window' | 'login' | 'updates' | 'remove'

function Preferences({ initial }: { initial: Awaited<ReturnType<typeof preferences>> }) {
  const [settings, setSettings] = useState(initial.settings)
  const [menu, setMenu] = useState(initial.menu.on)
  const [status, setStatus] = useState<TrayPreferences | { error: string } | null>(null)
  const tray = status && 'available' in status ? status : null
  const [attempt, setAttempt] = useState(0)
  const [error, setError] = useState<{ area: Area; message: string } | null>(null)
  const [saving, setSaving] = useState(false)
  const writing = useRef(false)
  const mac = desktopInfo()?.os === 'macos'
  const removal = removalFor(initial.installation)

  useEffect(() => watchTray(setStatus, e => setStatus({ error: shellError(e) })), [attempt])

  // Commit one change at a time. On refusal the controls still show the saved values.
  const change = (area: Area, write: () => Promise<void>) => {
    if (writing.current) return
    writing.current = true
    setSaving(true)
    setError(null)
    void write()
      .catch(e => setError({ area, message: shellError(e) }))
      .finally(() => {
        writing.current = false
        setSaving(false)
      })
  }
  const save = (area: Area, next: ShellSettings) =>
    change(area, async () => {
      await shell.setSettings(next)
      setSettings(next)
    })
  const { boot } = settings
  const start = (key: keyof typeof boot, on: boolean) =>
    change('login', async () => {
      const next = loginChoice(boot, settings.server.set_up, key, on)
      const registered = await shell.setAutostart(next.on, next)
      if (registered === next.on) setSettings({ ...settings, boot: next })
    })
  const problem = (area: Area) =>
    error?.area === area ? <FieldError message={error.message} /> : null

  return (
    <Stack as="section" gap="lg">
      <PageRow id="user_desktop">
        <p className={sectionCls}>Window and notifications</p>
        <SettingSwitch
          label={mac ? 'Keep running in the menu bar' : 'Close to tray'}
          hint={
            !tray
              ? undefined
              : tray.available
                ? 'Keep the app running when you close the window.'
                : 'No tray was found. Closing the window quits the app.'
          }
          disabled={saving || !tray?.available}
          value={!!tray?.available && settings.minimize_to_tray}
          onChange={minimize_to_tray => save('window', { ...settings, minimize_to_tray })}
        />
        <SettingSwitch
          label="Mute notifications"
          hint="Pause desktop notifications for all accounts on this computer."
          disabled={saving || !tray}
          value={tray?.muted ?? settings.mute_notifications}
          onChange={on => change('window', () => shell.muteNotifications(on))}
        />
        {status && 'error' in status && (
          <SettingNotes>
            <FieldError message={status.error} />
            <Button
              place="self-start"
              onClick={() => {
                setStatus(null)
                setAttempt(n => n + 1)
              }}
            >
              Try again
            </Button>
          </SettingNotes>
        )}
        {menu !== null && (
          <SettingSwitch
            label="Show in the application menu"
            hint="Offer this AppImage for links and .rchat files. Keep the file in this folder."
            value={menu}
            disabled={saving}
            onChange={on => change('window', async () => setMenu(await shell.appImageMenu(on)))}
          />
        )}
        {initial.menu.error && (
          <SettingNotes>
            <p className="text-xs text-on-surface-variant">{initial.menu.error}</p>
          </SettingNotes>
        )}
        {problem('window')}
      </PageRow>
      <PageRow id="user_login">
        <p className={sectionCls}>Startup</p>
        <SettingSwitch
          label="Start on login"
          hint={
            initial.login.error
              ? notAName(initial.login.error)
              : 'Choose what starts when you sign in to this computer.'
          }
          disabled={saving || initial.login.on === null}
          value={boot.on}
          onChange={on => start('on', on)}
        />
        {boot.on && (
          <SettingNotes>
            <CheckRow
              label="Open the app"
              checked={boot.client}
              disabled={saving}
              onChange={on => start('client', on)}
            />
            <CheckRow
              label="Start hidden"
              line={
                mac ? 'Open the window from the menu bar.' : 'The window opens if there’s no tray.'
              }
              checked={boot.hidden && boot.client}
              disabled={saving || !boot.client}
              onChange={on => start('hidden', on)}
            />
            <CheckRow
              label="Start my server"
              line={settings.server.set_up ? undefined : 'Set up a server first.'}
              checked={settings.server.set_up && boot.server}
              disabled={saving || !settings.server.set_up}
              onChange={on => start('server', on)}
            />
          </SettingNotes>
        )}
        {problem('login')}
      </PageRow>
      <PageRow id="user_capture">
        <p className={sectionCls}>Streamer mode</p>
        <CapturePrograms />
      </PageRow>
      <PageRow id="user_updates">
        <DesktopUpdates settings={settings} saving={saving} save={next => save('updates', next)} />
        {problem('updates')}
      </PageRow>
      <PageRow id="user_uninstall">
        <p className={sectionCls}>Uninstall</p>
        <SettingRow
          title="Remove from this computer"
          line={removal.line}
          notes={
            <Stack gap="xs">
              {(boot.on || menu) && (
                <p className="text-xs text-on-surface-variant">
                  {boot.on && 'Turn off Start on login first. '}
                  {menu && 'Turn off Show in the application menu before deleting the AppImage.'}
                </p>
              )}
              <p className="text-xs text-on-surface-variant">
                Back up keys and any server data you need before removing app data.
              </p>
            </Stack>
          }
          control={
            removal.action && (
              <Button
                size="md"
                variant="tonal"
                place="self-start"
                disabled={saving}
                onClick={() => change('remove', shell.locateInstallation)}
              >
                {removal.action}
              </Button>
            )
          }
        />
        {problem('remove')}
      </PageRow>
    </Stack>
  )
}

function FromShell() {
  const load = useRequest(preferences, [])
  return (
    <Loaded load={load} what="desktop settings">
      {initial => <Preferences initial={initial} />}
    </Loaded>
  )
}

export function DesktopSection() {
  return desktopInfo() && inShell() ? <FromShell /> : null
}
