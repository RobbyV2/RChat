import type { BootSettings, Installation } from './platform/desktop'

// The last unticked item also turns Start on login off. A fresh opt-in always starts at
// least the client, even after a server was removed or restored on another installation.
export function loginChoice(
  current: BootSettings,
  setUp: boolean,
  key: keyof BootSettings,
  on: boolean
): BootSettings {
  const next = { ...current, [key]: on }
  if (!setUp) next.server = false
  if (!next.client && !next.server) {
    if (key === 'on' && on) next.client = true
    else next.on = false
  }
  return next
}

// These actions only show the system location. Removing the app is always a separate
// decision, in the installer, the package manager or the file manager.
export function removalFor(source: Installation) {
  switch (source) {
    case 'msi':
    case 'nsis':
      return {
        line: 'Quit the app, then choose Uninstall in Windows Settings.',
        action: 'Open installed apps',
      }
    case 'scoop':
      return { line: 'Quit the app, then run scoop uninstall rchat in PowerShell.' }
    case 'mac':
      return {
        line: 'Quit the app, then move it to the Trash in Finder.',
        action: 'Show in Finder',
      }
    case 'appimage':
      return {
        line: 'Quit the app, then delete the AppImage from its folder.',
        action: 'Show AppImage',
      }
    case 'package':
      return {
        line: 'Quit the app, then remove it with the package manager you used to install it.',
      }
    default:
      return { line: 'Quit the app, then remove it using the original installer.' }
  }
}
