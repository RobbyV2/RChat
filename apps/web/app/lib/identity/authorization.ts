import type { AuthorizationDecision, AuthorizationRequest, ReAuthBody } from '../api/gen'
import { needsStepUp } from './consent'
import { decision, type PermissionChoice } from './device'

export const authorizationHandle = (path: string | undefined) =>
  path?.match(/^\/authorize\/(rcs_[a-zA-Z0-9_-]{43})\/?$/)?.[1] ?? null

export const logoutHandle = (path: string | undefined) =>
  path?.match(/^\/logout\/(rcs_[a-zA-Z0-9_-]{43})\/?$/)?.[1] ?? null

export const accountPreference = (origin: string, id: string) =>
  'rchat_consent_account@' + origin + '/' + id

// A login hint can preselect a held account but cannot silently switch one.
// Only a remembered choice resolves an ambiguous silent request.
export function accountSelection(
  users: readonly string[],
  current: string | undefined,
  hint: string | null,
  remembered: string | null
) {
  const saved = remembered && users.includes(remembered) ? remembered : null
  const suggested = hint && users.includes(hint) ? hint : null
  const ordered = saved ? [saved, ...users.filter(user => user !== saved)] : [...users]
  const selected = suggested ?? saved ?? (current && users.includes(current) ? current : ordered[0])
  return {
    users: ordered,
    selected,
    remembered: saved,
    mustChoose: users.length > 1 && (!saved || selected !== saved),
  }
}

type ChoiceRequest = Pick<
  AuthorizationRequest,
  'prompts' | 'covered' | 'reauthenticate' | 'scopes' | 'selected_servers' | 'join_servers'
>

export function automaticDecision(
  request: ChoiceRequest,
  signedIn: boolean,
  select: boolean
): AuthorizationDecision | null {
  const silent = request.prompts.includes('none')
  if (
    !silent &&
    (!signedIn ||
      !request.covered ||
      select ||
      request.prompts.length ||
      request.reauthenticate ||
      needsStepUp(request.scopes) ||
      request.scopes.includes('webhook.incoming'))
  )
    return null
  return {
    approve: true,
    scopes: request.scopes,
    servers: request.selected_servers,
    joins: request.join_servers,
    ...(select ? { select_account: true } : {}),
  }
}

export function joinPicks(text: string) {
  const names = [...new Set(text.split(/[\s,]+/).filter(Boolean))]
  return names.length && names.length <= 5 && names.every(n => /^[a-zA-Z0-9_-]{1,64}$/.test(n))
    ? names
    : null
}

export function approval(
  choice: PermissionChoice,
  joins: string[] | null,
  remember: boolean,
  proof?: ReAuthBody
): AuthorizationDecision {
  if (choice.scopes.includes('servers.join') && joins === null)
    throw new Error('Choose at least one server to join.')
  return {
    ...decision(choice, true, proof),
    remember_account: remember,
    ...(choice.scopes.includes('servers.join') ? { joins: joins! } : {}),
  }
}

// The provider checks the registered address. Also check that the destination
// agrees with the host the page showed before opening it on this device.
export function checkedReturn(address: string, host: string) {
  const url = new URL(address)
  const scheme = url.protocol.slice(0, -1)
  if (
    url.username ||
    url.password ||
    url.hash ||
    (url.hostname || scheme) !== host ||
    !(
      scheme === 'https' ||
      (scheme === 'http' && ['127.0.0.1', '[::1]'].includes(url.hostname)) ||
      /^[a-z][a-z0-9+.-]*\.[a-z0-9+.-]*$/.test(scheme)
    )
  )
    throw new Error('The return address changed. Start over from the application.')
  return address
}
