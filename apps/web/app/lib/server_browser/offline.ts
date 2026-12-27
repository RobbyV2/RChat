import type { Download } from '../offline/download'
import { fold } from './catalog'

export const connected = () => typeof navigator === 'undefined' || navigator.onLine !== false

export function watchConnection(changed: () => void) {
  window.addEventListener('online', changed)
  window.addEventListener('offline', changed)
  return () => {
    window.removeEventListener('online', changed)
    window.removeEventListener('offline', changed)
  }
}

// A cold start may only list downloads that belong to the selected local owner.
// Never infer server membership from a cached DM, a revoked copy or a sensitive label.
export function downloadedServers(rows: readonly Download[], query: string) {
  const words = fold(query.slice(0, 240)).split(/\s+/u).filter(Boolean)
  const servers = new Map<string, Download[]>()
  for (const row of rows) {
    if (
      !row.server ||
      !row.scope.startsWith('c:') ||
      row.denied ||
      row.sensitive ||
      (!row.saved && !row.pending)
    )
      continue
    const text = fold(row.server + ' ' + row.label)
    if (!words.every(word => text.includes(word))) continue
    const channels = servers.get(row.server) ?? []
    channels.push(row)
    servers.set(row.server, channels)
  }
  return Array.from(servers, ([name, channels]) => ({ name, channels }))
}
