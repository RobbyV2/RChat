import type { Live } from '../place/live'

export const connectivity: Live<boolean> = {
  get: () => typeof navigator === 'undefined' || navigator.onLine !== false,
  subscribe(changed) {
    const page = globalThis.window
    if (!page?.addEventListener) return () => {}
    page.addEventListener('online', changed)
    page.addEventListener('offline', changed)
    return () => {
      page.removeEventListener('online', changed)
      page.removeEventListener('offline', changed)
    }
  },
}

export async function storageStatus() {
  const storage = typeof navigator === 'undefined' ? undefined : navigator.storage
  const estimate = await storage?.estimate?.().catch(() => undefined)
  const persistent = await storage?.persisted?.().catch(() => undefined)
  return { ...estimate, persistent, canRequest: typeof storage?.persist === 'function' }
}

export const requestPersistence = () => navigator.storage.persist()

export function constrainedNetwork() {
  if (typeof navigator === 'undefined') return false
  const net = (
    navigator as Navigator & {
      connection?: { saveData?: boolean; metered?: boolean; type?: string }
    }
  ).connection
  return !!(net?.saveData || net?.metered || net?.type === 'cellular')
}
