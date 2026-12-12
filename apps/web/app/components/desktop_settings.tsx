'use client'

import { useRef, useState } from 'react'
import { desktopInfo, inShell, shell, shellError, type ShellSettings } from '../lib/platform/desktop'
import { CapturePrograms } from './capture_programs'
import { DesktopUpdates } from './desktop_updates'
import { Loaded, useRequest } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

const preferences = async () => {
  const [settings, autostart, update] = await Promise.all([
    shell.settings(),
    shell.autostart(),
    shell.updateStatus(),
  ])
  return { settings, autostart, update }
}

function Preferences({ initial }: { initial: Awaited<ReturnType<typeof preferences>> }) {
  const [settings, setSettings] = useState(initial.settings)
  const [autostart, setAutostart] = useState(initial.autostart)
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
        <SettingSwitch
          label="Start on login"
          hint="Start in the tray when you sign in to your computer."
          disabled={saving}
          value={autostart}
          onChange={on => change(async () => {
            await shell.setAutostart(on)
            setAutostart(on)
          })}
        />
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
