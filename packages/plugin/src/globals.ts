const blocked = [
  'fetch',
  'XMLHttpRequest',
  'WebSocket',
  'EventSource',
  'WebTransport',
  'importScripts',
  'Worker',
  'SharedWorker',
  'BroadcastChannel',
  'indexedDB',
  'caches',
  'RTCPeerConnection',
] as const

export function hardenGlobals(target: Record<string, unknown>): string[] {
  const removed: string[] = []
  for (const name of blocked) {
    if (!(name in target)) continue
    try {
      Object.defineProperty(target, name, {
        value: undefined,
        configurable: false,
        writable: false,
      })
      removed.push(name)
    } catch {
      // A host may expose a non-configurable platform object. The host frame CSP remains the barrier.
    }
  }
  return removed
}

export const blockedGlobals = blocked
