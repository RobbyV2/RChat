'use client'

import { useRef, useState } from 'react'
import { loginChoice } from '../lib/desktop_choices'
import { desktopInfo, inShell, shell, shellError, type ShellSettings } from '../lib/platform/desktop'
import { CapturePrograms } from './capture_programs'
import { CheckRow } from './controls'
import { DesktopUpdates } from './desktop_updates'
import { Loaded, useRequest } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

// A managed or unavailable system entry should never block other desktop preferences.
const systemChoice = async (read: () => Promise<boolean | null>) => {
  try {
    return { on: await read(), error: null }
  } catch (e) {
    return { on: null, error: shellError(e) }
  }
}

const preferences = async () => {
  const [settings, login, menu, update] = await Promise.all([
    shell.settings(),
    systemChoice(shell.autostart),
    systemChoice(() => desktopInfo()?.os === 'linux' ? shell.appImageMenu() : Promise.resolve(null)),
    shell.updateStatus(),
  ])
  settings.boot = { ...settings.boot, on: login.on === true }
  return { settings, login, menu, update }
}

function Preferences({ initial }: { initial: Awaited<ReturnType<typeof preferences>> }) {
  const [settings, setSettings] = useState(initial.settings)
  const [menu, setMenu] = useState(initial.menu.on)
  const [error, setError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const writing = useRef(false)
  // Commit one change at a time. On refusal the controls still show the saved values.
  const change = (write: () => Promise<void>) => {
    if (writing.current) return
    writing.current = true
    setSaving(true)
    setError(null)
    void write().catch(e => setError(shellError(e))).finally(() => {
      writing.current = false
      setSaving(false)
    })
  }
  const save = (next: ShellSettings) => change(async () => {
    await shell.setSettings(next)
    setSettings(next)
  })
  const { boot } = settings
  const start = (key: keyof typeof boot, on: boolean) => change(async () => {
    const next = loginChoice(boot, settings.server.set_up, key, on)
    const registered = await shell.setAutostart(next.on, next)
    if (registered === next.on) setSettings({ ...settings, boot: next })
  })
  return (
    <>
      <section>
        <p className={sectionCls}>Desktop app</p>
        <SettingSwitch
          label="Close to tray"
          hint="Keep the app running when you close the window."
          disabled={saving}
          value={settings.minimize_to_tray}
          onChange={minimize_to_tray => save({ ...settings, minimize_to_tray })}
        />
        {menu !== null && (
          <SettingSwitch
            label="Show in the application menu"
            hint="Use this AppImage for the launcher and offer it for links and .rchat files. Keep the file in this folder."
            value={menu}
            disabled={saving}
            onChange={on => change(async () => setMenu(await shell.appImageMenu(on)))}
          />
        )}
        {initial.menu.error && (
          <SettingNotes>
            <p className="text-xs text-on-surface-variant">{initial.menu.error}</p>
          </SettingNotes>
        )}
        <SettingSwitch
          label="Start on login"
          hint="Choose what starts when you sign in to this computer."
          disabled={saving || initial.login.on === null}
          value={boot.on}
          onChange={on => start('on', on)}
        />
        {initial.login.error && (
          <SettingNotes>
            <p className="text-xs text-on-surface-variant">{initial.login.error}</p>
          </SettingNotes>
        )}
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
              line="The window opens if there’s no tray."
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
        <CapturePrograms />
        {error && (
          <SettingNotes>
            <p role="alert" className="text-xs text-error">{error}</p>
          </SettingNotes>
        )}
      </section>
      <DesktopUpdates initial={initial.update} settings={settings} saving={saving} save={save} />
    </>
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
