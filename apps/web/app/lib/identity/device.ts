import type { AuthorizationDecision, DeviceReview, ReAuthBody, WebhookPick } from '../api/gen'
import { scopeDef } from './consent'

// Require manual input. A pasted address, even one containing a valid code,
// must never turn into an approval request.
export const typedDeviceCode = (input: string): string | null => {
  const letters = input.replace(/[\s-]/g, '').toUpperCase()
  return /^[BCDFGHJKLMNPQRSTVWXZ]{8}$/.test(letters)
    ? letters.slice(0, 4) + '-' + letters.slice(4)
    : null
}

export const confirmDevice = (review: DeviceReview, scopes: string[]) =>
  !review.application || scopes.some(s => scopeDef(s)?.strong)

export type PermissionChoice = {
  scopes: string[]
  servers: string[]
  webhook: WebhookPick | null
}

export const decision = (
  choice: PermissionChoice,
  approve: boolean,
  reauth?: ReAuthBody
): AuthorizationDecision => {
  if (!approve) return { approve: false }
  const { scopes, servers, webhook } = choice
  return {
    approve: true,
    scopes,
    ...(scopes.includes('servers') ? { servers } : {}),
    ...(scopes.includes('webhook.incoming') ? { webhook } : {}),
    ...(reauth ? { reauth } : {}),
  }
}
