import { savedConnection } from '../instances'
import type { AccountSession } from './session'

export { savedConnection }

export function createSavedSession(origin: string, username?: string | null): AccountSession {
  const conn = savedConnection(origin)
  // Keep the client and wire modules cold-importable without loading the store.
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { AccountSession } = require('./session') as typeof import('./session')
  return new AccountSession(conn, undefined, undefined, username)
}
