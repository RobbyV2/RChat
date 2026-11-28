// Sign-in and account administration shapes the client keeps besides the API types.
import type { ServerResult, AuthResp } from './api/gen'

export type AuthResponse = AuthResp

// What became of one server an account was to join.
export type AddedServer = ServerResult

export type AccountFilter = 'all' | 'temporary' | 'expired'

// A server a new account joins, with the roles it gets there.
export interface AccountServer {
  server: string
  roles: number[]
}

export interface ProviderConfirmation {
  provider: string
  code: string
  expires_at: number
}

export interface ExchangeRequest {
  confirm_as?: string
  code: string
  verifier: string
  username?: string
}

export type ExchangeResponse =
  | ({ kind: 'session'; end_session: boolean; confirmation?: ProviderConfirmation } & AuthResponse)
  | { kind: 'pick_username'; suggestion: string | null; reason: 'taken' | 'invalid' }
  | { kind: 'linked'; provider: string }
