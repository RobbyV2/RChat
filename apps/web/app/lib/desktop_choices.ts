import type { BootSettings } from './platform/desktop'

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
