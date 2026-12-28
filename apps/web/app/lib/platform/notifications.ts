// System notifications and the app badge, behind one interface so native shells (Tauri on
// desktop, Android, iOS) can plug in their own adapter. The web one is in `web_notifications.ts`.

export type Permission = 'granted' | 'denied' | 'default' | 'unsupported'

export interface NoticeOptions {
  title: string
  body: string
  // Notices with the same tag replace each other (one per channel or DM).
  tag: string
  icon?: string
  // Alert again when replacing a notice with the same tag.
  renotify?: boolean
  onClick: () => void
  // A sign-out invalidates outstanding notices, even if the OS still shows them.
  signal?: AbortSignal
}

// A chat can stay visible behind another window. Receiving a message there is
// not the same as seeing it. Headless consumers have no window to check.
export const inForeground = () =>
  typeof document === 'undefined' ||
  (document.visibilityState === 'visible' && (document.hasFocus?.() ?? true))

// What the favicon shows: nothing, an unread dot, or a notification dot.
export type TabMark = 'none' | 'unread' | 'pings'

export interface NoticeHandle {
  close: () => void
}

export interface Notifier {
  supported: () => boolean
  permission: () => Permission
  requestPermission: () => Promise<Permission>
  // Null when the platform refused to show it.
  show: (opts: NoticeOptions) => NoticeHandle | null
  // Schedule, replace or cancel a device-held reminder. Only mobile shells support this.
  reminder?: (scope: string, id: string, at: number | null) => Promise<void>
  // Calls back when the permission changes outside the app (e.g. revoked in site settings).
  onPermissionChange: (cb: (p: Permission) => void) => () => void
  // Unseen notification count on the app icon; 0 clears it.
  setBadge: (count: number) => void
  // The whole tab or window title (the place on screen, with the unseen count).
  setTitle: (title: string) => void
  // The favicon's dot, where there is a favicon.
  setMark: (mark: TabMark) => void
}

export const permissionOf = (raw: unknown): Permission =>
  raw === 'granted' || raw === 'denied' || raw === 'default' ? raw : 'default'

export function notificationBlock(permission: Permission, native: boolean) {
  if (permission === 'denied')
    return native
      ? 'Allow notifications for RChat in your device settings.'
      : 'Allow notifications in your browser’s site settings.'
  if (permission === 'unsupported')
    return native
      ? 'Notifications are unavailable on this device.'
      : 'Notifications need a supported browser and a secure connection.'
}

// Call directly from the user's gesture, before starting work that can lose activation.
export async function allowNotifications(system: Notifier, native: boolean) {
  let permission = system.permission()
  if (permission === 'default') permission = await system.requestPermission()
  if (permission !== 'granted')
    throw new Error(
      notificationBlock(permission, native) ?? 'Notification permission was not granted.'
    )
}
