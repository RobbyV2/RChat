// The Tauri shell (desktop and mobile). It defines `window.__RCHAT_DESKTOP__` before the page
// loads; the web build never has it. Calls go through `invoke` so tests can pass a fake.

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

export interface ShellSettings {
  minimize_to_tray: boolean
  mute_notifications: boolean
  auto_update: boolean
  channel: Channel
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

export interface TrayPreferences {
  available: boolean
  muted: boolean
}

export interface Shell {
  settings: () => Promise<ShellSettings>
  // Only close behavior and update preferences belong to this command.
  setSettings: (next: ShellSettings) => Promise<void>
  appMenu: (at: Pick<DOMRect, 'left' | 'bottom'>) => Promise<void>
  installation: () => Promise<Installation>
  locateInstallation: () => Promise<void>
  trayPreferences: () => Promise<TrayPreferences>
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
  setSettings: settings => call('set_desktop_settings', { settings }),
  appMenu: ({ left, bottom }) => call('app_menu', {
    x: Math.max(0, Math.round(left)),
    y: Math.max(0, Math.round(bottom)),
  }),
  installation: () => call('installation'),
  locateInstallation: () => call('locate_installation'),
  trayPreferences: () => call('tray_preferences'),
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

type MenuSection = 'desktop' | 'sync' | 'information' | 'updates'

// Drain the native choice after subscribing. No menu event payload can open a dialog.
export function watchMenuSections(
  open: (section: MenuSection) => void,
  register = listen,
  call = invoke
) {
  let live = true
  let pending = Promise.resolve()
  const read = () => {
    pending = pending.then(async () => {
      if (!live) return
      const section = await call('take_menu_section')
      if (!live) return
      if (section === 'desktop' || section === 'sync' || section === 'information' || section === 'updates')
        open(section)
    }).catch(() => {})
  }
  const off = register('menu-section', read)
  void off.then(read, () => {})
  return () => {
    live = false
    void off.then(stop => stop(), () => {})
  }
}

// Subscribe first, then hydrate. A fast startup check can finish before listeners attach.
// Both IPC results and events carry a monotonic revision, including progress reports.
export function watchUpdates(
  receive: (state: UpdateStatus) => void,
  failed: (error: unknown) => void,
  register = listen,
  read = shell.updateStatus
) {
  let live = true
  let seen = -1
  const accept = (state: UpdateStatus) => {
    if (!live || state.revision <= seen) return
    seen = state.revision
    receive(state)
  }
  const off = register('update-state', value => {
    const next = updateStatus.parse(value)
    if (next.ok) accept(next.value)
  })
  void off.then(async () => {
    if (live) accept(await read())
  }).catch(e => {
    if (live) failed(e)
  })
  return () => {
    live = false
    void off.then(stop => stop(), () => {})
  }
}

// Errors from the shell are plain strings.
export const shellError = (e: unknown) =>
  typeof e === 'string' ? e : e instanceof Error ? e.message : 'Something went wrong'
