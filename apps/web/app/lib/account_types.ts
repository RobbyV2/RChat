// Sign-in and account administration shapes the client keeps besides the API types.
import type {
  AuthResp,
  Confirmation,
  ExchangeReq,
  ExchangeResp,
  SecondFactorReq,
  ServerResult,
} from './api/gen'

export type AuthResponse = AuthResp

// What became of one server an account was to join.
export type AddedServer = ServerResult

export type AccountFilter = 'all' | 'temporary' | 'expired'

// A server a new account joins, with the roles it gets there.
export interface AccountServer {
  server: string
  roles: number[]
}

export type ProviderConfirmation = Confirmation
export type ExchangeRequest =
  (ExchangeReq & { forward?: true }) | { factor: SecondFactorReq; confirm_as?: string }
export type ExchangeResponse = ExchangeResp
