// The Tauri shell (desktop and mobile). It defines `window.__RCHAT_DESKTOP__` before the page
// loads; the web build never has it. Calls go through `invoke` so tests can pass a fake.

import { bool, obj, type Infer } from '../schema'
import { updateStatus, type UpdateAction, type UpdateStatus } from '../desktop_updates'
import {
  captureSelection,
  runningChoices,
  type CaptureSelection,
  type ProgramName,
  type RunningChoices,
} from '../capture_programs'

export type DesktopOs = 'windows' | 'macos' | 'linux'
export type MobileOs = 'android' | 'ios'
export type ShellOs = DesktopOs | MobileOs

export interface ShellInfo {
  os: ShellOs
  version: string
}

export interface DesktopInfo extends ShellInfo {
  os: DesktopOs
}

const DESKTOP: readonly string[] = ['windows', 'macos', 'linux']
const OSES: readonly string[] = [...DESKTOP, 'android', 'ios']

export const shellInfo = (
  w: unknown = typeof window === 'undefined' ? undefined : window
): ShellInfo | null => {
  const raw = (w as { __RCHAT_DESKTOP__?: unknown } | undefined)?.__RCHAT_DESKTOP__
  if (typeof raw !== 'object' || raw === null) return null
  const { os, version } = raw as Record<string, unknown>
  return typeof os === 'string' && OSES.includes(os) && typeof version === 'string'
    ? { os: os as ShellOs, version }
    : null
}

// Where this page gets WebRTC from. The Linux app carries its own engine and says whether it
// started; the other apps use the system's webview.
export type WebRtcHost =
  { kind: 'browser' } | { kind: 'webview' } | { kind: 'engine'; error: string | null }

const ENGINE_ERROR_MAX = 200

export const webRtcHost = (
  w: unknown = typeof window === 'undefined' ? undefined : window
): WebRtcHost => {
  const shell = shellInfo(w)
  if (!shell) return { kind: 'browser' }
  if (shell.os !== 'linux') return { kind: 'webview' }
  const engine = (w as { __TAURI_WEBRTC__?: unknown }).__TAURI_WEBRTC__
  const error =
    typeof engine === 'object' && engine !== null ? (engine as { error?: unknown }).error : null
  return {
    kind: 'engine',
    error: typeof error === 'string' && error !== '' ? error.slice(0, ENGINE_ERROR_MAX) : null,
  }
}

// The shell on a computer: window chrome, tray, updates.
export const desktopInfo = (
  w: unknown = typeof window === 'undefined' ? undefined : window
): DesktopInfo | null => {
  const info = shellInfo(w)
  return info && DESKTOP.includes(info.os) ? (info as DesktopInfo) : null
}

// The shell on a phone or tablet.
export const mobileOs = (
  w: unknown = typeof window === 'undefined' ? undefined : window
): MobileOs | null => {
  const os = shellInfo(w)?.os
  return os === 'android' || os === 'ios' ? os : null
}

// True only inside the real shell, where native calls work.
export const inShell = (w: unknown = typeof window === 'undefined' ? undefined : window) =>
  shellInfo(w) !== null && typeof w === 'object' && w !== null && '__TAURI_INTERNALS__' in w

export type InvokeArgs = Record<string, unknown> | Uint8Array
export type Invoke = <T>(
  cmd: string,
  args?: InvokeArgs,
  options?: { headers: Record<string, string> }
) => Promise<T>

// Loaded on first use, so the web build never downloads it.
export const invoke: Invoke = async (cmd, args, options) => {
  const core = await import('@tauri-apps/api/core')
  return core.invoke(cmd, args, options)
}

// Brings the window this page runs in to the front.
export const focusWindow = async () => {
  const { getCurrentWindow } = await import('@tauri-apps/api/window')
  await getCurrentWindow().setFocus()
}

export const listen = async (event: string, cb: (payload?: unknown) => void) => {
  const events = await import('@tauri-apps/api/event')
  return events.listen(event, ev => cb(ev.payload))
}

export type Channel = 'stable' | 'weekly'
export type Installation = 'package' | 'scoop' | 'nsis' | 'msi' | 'mac' | 'appimage' | 'other'

export interface BootSettings {
  on: boolean
  client: boolean
  hidden: boolean
  server: boolean
}

export interface ServerAccess {
  mode: 'local' | 'https'
  address: string
  proxy: 'local' | 'device'
  proxy_device: string
}

// Empty `data_dir`, `database_url` and `listen` mean the built-in choice. The shell sends
// `database_url` and `extra` blank: the two flags say whether one is set.
export interface ServerSettings {
  set_up: boolean
  run_on_open: boolean
  confirm_quit: boolean
  name: string
  port: number
  data_dir: string
  access: ServerAccess
  serve_web: boolean
  database_url: string
  listen: string
  relay: boolean
  extra: string
  database_url_set: boolean
  extra_set: boolean
}

export interface PageSettings {
  minimize_to_tray: boolean
  auto_update: boolean
  channel: Channel
}

export interface ShellSettings extends PageSettings {
  mute_notifications: boolean
  boot: BootSettings
  server: ServerSettings
  resume_server: boolean
  resume_window: boolean
}

const readUpdate = (value: unknown): UpdateStatus => {
  const result = updateStatus.parse(value)
  if (!result.ok) throw new Error('Could not read update status')
  return result.value
}

const trayState = obj({ available: bool, muted: bool })
export type TrayPreferences = Infer<typeof trayState>

export interface Shell {
  settings: () => Promise<ShellSettings>
  // Only close behavior and update preferences belong to this command.
  setSettings: (next: PageSettings) => Promise<void>
  appMenu: (at: Pick<DOMRect, 'left' | 'bottom'>) => Promise<void>
  installation: () => Promise<Installation>
  locateInstallation: () => Promise<void>
  muteNotifications: (on: boolean) => Promise<void>
  autostart: () => Promise<boolean>
  setAutostart: (on: boolean, choices?: BootSettings) => Promise<boolean | null>
  appImageMenu: (on?: boolean) => Promise<boolean | null>
  updateStatus: () => Promise<UpdateStatus>
  update: (token: number, action: UpdateAction) => Promise<UpdateStatus>
  takeLinks: (batch?: number) => Promise<string[]>
  openExternal: (url: string) => Promise<void>
  captureRunning: () => Promise<boolean>
  capturePrograms: () => Promise<CaptureSelection>
  setCapturePrograms: (programs: readonly ProgramName[]) => Promise<boolean>
  runningPrograms: () => Promise<RunningChoices | null>
}

export const shellOf = (call: Invoke): Shell => ({
  settings: () => call('desktop_settings'),
  setSettings: ({ minimize_to_tray, auto_update, channel }) =>
    call('set_desktop_settings', {
      settings: { minimize_to_tray, auto_update, channel },
    }),
  appMenu: ({ left, bottom }) =>
    call('app_menu', {
      x: Math.max(0, Math.round(left)),
      y: Math.max(0, Math.round(bottom)),
    }),
  installation: () => call('installation'),
  locateInstallation: () => call('locate_installation'),
  muteNotifications: on => call('set_mute_notifications', { on }),
  autostart: () => call('autostart'),
  setAutostart: (on, choices) => call('set_autostart', choices ? { on, choices } : { on }),
  appImageMenu: on => call('appimage_menu', { on: on ?? null }),
  updateStatus: async () => readUpdate(await call('update_status')),
  update: async (token, action) => readUpdate(await call('update_action', { token, action })),
  takeLinks: batch => call('take_deep_links', batch === undefined ? undefined : { batch }),
  openExternal: url => call('open_external', { url }),
  captureRunning: async () => {
    const match = await call<unknown>('capture_running')
    if (typeof match !== 'boolean') throw new Error('Could not check programs')
    return match
  },
  capturePrograms: async () => {
    const found = captureSelection.parse(await call('capture_programs'))
    if (!found.ok) throw new Error('Could not read saved programs')
    return found.value
  },
  setCapturePrograms: programs => call('set_capture_programs', { programs }),
  runningPrograms: async () => {
    const found = runningChoices.parse(await call('running_programs'))
    if (!found.ok) throw new Error('Could not list programs')
    return found.value
  },
})

export const shell = shellOf(invoke)

// Install the listener before reading the startup snapshot. Both async registration
// and the first read may outlive their owner. Ignore late events even before unlisten
// finishes. A signal only invalidates native state, its payload has no authority.
type DesktopSource = {
  event: 'config-file' | 'update-state' | 'menu-section' | 'shell-settings'
  accept: (value: unknown) => void
  read: () => Promise<unknown>
}

export function observeDesktop(
  { event, read, accept }: DesktopSource,
  register = listen,
  failed: (error: unknown) => void = () => {}
) {
  let live = true
  let reading = false
  let dirty = false
  const report = (error: unknown) => {
    if (live) failed(error)
  }
  const refresh = async () => {
    if (!live) return
    if (reading) {
      dirty = true
      return
    }
    reading = true
    do {
      dirty = false
      try {
        const value = await read()
        // A pending tray change supersedes a snapshot. A menu read consumes a choice.
        if (live && !(dirty && event === 'shell-settings')) accept(value)
      } catch (e) {
        report(e)
      }
    } while (live && dirty)
    reading = false
  }
  const off = register(event, value => {
    if (!live) return
    if (event === 'menu-section' || event === 'shell-settings') void refresh()
    else accept(value)
  })
  void off.then(refresh, report)
  return () => {
    if (!live) return
    live = false
    void off.then(stop => stop()).catch(() => {})
  }
}

type MenuSection = 'desktop' | 'sync' | 'information' | 'updates'

export function watchMenuSections(
  open: (section: MenuSection) => void,
  register = listen,
  call = invoke
) {
  return observeDesktop(
    {
      event: 'menu-section',
      read: () => call('take_menu_section'),
      accept: section => {
        if (
          section === 'desktop' ||
          section === 'sync' ||
          section === 'information' ||
          section === 'updates'
        )
          open(section)
      },
    },
    register
  )
}

// Both IPC results and events carry a monotonic revision, including progress reports.
export function watchUpdates(
  receive: (state: UpdateStatus) => void,
  failed: (error: unknown) => void,
  register = listen,
  read = shell.updateStatus
) {
  let seen = -1
  return observeDesktop(
    {
      event: 'update-state',
      read,
      accept: value => {
        const next = updateStatus.parse(value)
        if (!next.ok || next.value.revision <= seen) return
        seen = next.value.revision
        receive(next.value)
      },
    },
    register,
    e => {
      if (seen < 0) failed(e)
    }
  )
}

export function watchTray(
  receive: (tray: TrayPreferences) => void,
  failed: (error: unknown) => void,
  register = listen,
  read = () => invoke('tray_preferences')
) {
  return observeDesktop(
    {
      event: 'shell-settings',
      read,
      accept: value => {
        const next = trayState.parse(value)
        if (next.ok) receive(next.value)
        else failed(new Error('Could not read tray settings'))
      },
    },
    register,
    failed
  )
}

// Errors from the shell are plain strings.
export const shellError = (e: unknown) =>
  typeof e === 'string' ? e : e instanceof Error ? e.message : 'Something went wrong'
