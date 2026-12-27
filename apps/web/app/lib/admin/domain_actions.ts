import { statusOf } from '../api_errors'
import { apiOriginOf, ask, ops, sendTo, type Ask } from '../asks'
import type { ResultOf } from '../api/ops'
import type { AccountSession } from '../client/session'
import { hostOf } from '../qualified'
import { serverHost } from '../remote/servers'
import { sameSecret } from '../secret'
import type { ReAuthBody } from '../types'

export type Domain = ResultOf<typeof ops.admin_domain>
export type DomainResult =
  ResultOf<typeof ops.admin_add_domain> | ResultOf<typeof ops.admin_check_domain>

export type DomainCap = { id: number; name: string } | null

export type DomainProposal =
  | { kind: 'add'; fields: { host: string; label?: string; listed: boolean } }
  | {
      kind: 'edit'
      domain: Domain
      capName?: string
      fields: { label?: string; listed?: boolean; cap_profile?: number | null }
    }
  | { kind: 'disable'; domain: Domain }
  | { kind: 'check'; domain: Domain }

export function domainLock(domain: Domain) {
  if (domain.primary || domain.source === 'primary')
    return 'PUBLIC_URL controls the primary address.'
  if (domain.source === 'file') return 'The configuration file controls this domain.'
  if (domain.state === 'disabled') return 'This address is disabled.'
  if (!['site', 'env'].includes(domain.source) || !['active', 'pending'].includes(domain.state))
    return 'This address is read-only.'
  return null
}

export function canVerify(domain: Domain) {
  return (
    domain.state === 'active' &&
    (domain.primary || domain.source === 'file' || domain.source === 'env')
  )
}

// Use exactly the values that will be reviewed for both the proof and the request.
// An empty edit label clears the override. Omitted fields must stay unchanged.
export function domainProposal(
  domain: Domain | null,
  host: string,
  label: string,
  listed: boolean,
  cap?: DomainCap
): DomainProposal | string {
  label = label.trim()
  if ([...label].length > 100 || /\p{Cc}/u.test(label))
    return 'Use a single line of up to 100 characters for the label.'
  if (!domain) {
    const address = serverHost(host)
    if (!address) return 'Enter a DNS name, optionally with a port, such as chat.example.org:8443.'
    return { kind: 'add', fields: { host: address, label: label || undefined, listed } }
  }
  const lock = domainLock(domain)
  if (lock) return lock
  if (cap && (!Number.isSafeInteger(cap.id) || cap.id <= 0)) return 'Choose a valid profile.'
  const capId = cap?.id ?? null
  const changeCap = cap !== undefined && capId !== (domain.cap_profile_id ?? null)
  const fields = {
    ...(changeCap && { cap_profile: capId }),
    ...(label !== (domain.label ?? '') && { label }),
    ...(listed !== domain.listed && { listed }),
  }
  if (!Object.keys(fields).length) return 'Change the label, listing or profile cap first.'
  return { kind: 'edit', domain, fields, ...(changeCap && cap && { capName: cap.name }) }
}

export function domainContext(change: DomainProposal) {
  switch (change.kind) {
    case 'add':
      return JSON.stringify([
        'add',
        change.fields.host,
        change.fields.label ?? '',
        change.fields.listed,
      ])
    case 'edit':
      return JSON.stringify([
        'edit',
        String(change.domain.id),
        change.fields.label ?? null,
        change.fields.listed ?? null,
        ...(change.fields.cap_profile === undefined ? [] : [change.fields.cap_profile]),
      ])
    case 'disable':
      return JSON.stringify(['disable', String(change.domain.id), 'sign_out'])
    case 'check':
      return JSON.stringify(['check', String(change.domain.id)])
  }
}

export function domainUnchanged(change: Exclude<DomainProposal, { kind: 'add' }>, latest: Domain) {
  const before = change.domain
  return (
    (change.kind === 'check' ? canVerify(latest) : !domainLock(latest)) &&
    before.id === latest.id &&
    before.host === latest.host &&
    before.primary === latest.primary &&
    before.state === latest.state &&
    before.source === latest.source &&
    before.label === latest.label &&
    before.listed === latest.listed &&
    (before.cap_profile_id ?? null) === (latest.cap_profile_id ?? null) &&
    (change.kind !== 'disable' || before.sessions === latest.sessions)
  )
}

function domainRequest(
  change: DomainProposal,
  reauth: ReAuthBody,
  signal: AbortSignal
): Ask<DomainResult> {
  switch (change.kind) {
    case 'add':
      return ask.call(ops.admin_add_domain, { body: { ...change.fields, reauth }, signal })
    case 'edit':
      return ask.call(ops.admin_edit_domain, {
        path: { id: change.domain.id },
        body: { ...change.fields, reauth },
        signal,
      })
    case 'disable':
      return ask.call(ops.admin_disable_domain, {
        path: { id: change.domain.id },
        body: { sessions: 'sign_out', reauth },
        signal,
      })
    case 'check':
      return ask.call(ops.admin_check_domain, {
        path: { id: change.domain.id },
        body: { reauth },
        signal,
      })
  }
}

export function usingDomain(account: AccountSession, domain: Domain) {
  return hostOf(apiOriginOf(account)) === domain.host
}

export async function applyDomainChange(
  account: AccountSession,
  change: DomainProposal,
  reauth: ReAuthBody,
  current: () => boolean
): Promise<DomainResult | undefined> {
  const signal = account.lifetime.sessionMark()
  const { token, adminPage } = account.store.getState()
  const sameSession = () => !signal.aborted && sameSecret(token, account.store.getState().token)
  const active = () => {
    const s = account.store.getState()
    return (
      current() &&
      sameSession() &&
      !!token &&
      !s.guest &&
      !!s.me?.is_site_admin &&
      adminPage === s.adminPage &&
      adminPage?.section === 'domains' &&
      adminPage.item === (change.kind === 'add' ? null : String(change.domain.id))
    )
  }
  if (!active()) return
  if (
    reauth.fresh_session ||
    !(reauth.password || reauth.words?.length || reauth.idp?.code || reauth.phrase?.sig)
  )
    throw new Error('Confirm your identity again to change a domain.')

  try {
    if (change.kind !== 'add') {
      if (change.kind === 'check') {
        if (!canVerify(change.domain))
          throw new Error('Only active configured addresses can be verified.')
      } else {
        const lock = domainLock(change.domain)
        if (lock) throw new Error(lock)
      }
      const latest = await sendTo(
        account,
        ask.call(ops.admin_domain, {
          path: { id: change.domain.id },
          signal,
        })
      )
      if (!active()) return
      if (!domainUnchanged(change, latest))
        throw new Error(
          'This domain changed. Close this dialog and refresh before confirming again.'
        )
    }
    const result = await sendTo(account, domainRequest(change, reauth, signal))
    if (!sameSession()) return
    if (change.kind !== 'add' && result.id !== change.domain.id)
      throw new Error('The server answered for a different domain. Refresh the domain list.')
    if (change.kind === 'add' && (!('state' in result) || result.state !== 'pending'))
      throw new Error('Refresh the domain list to check the new address.')
    if (change.kind === 'disable') {
      if (!('state' in result) || result.state !== 'disabled')
        throw new Error('The server did not confirm disabling this domain.')
      // This API origin will now answer 421 even for /me. On another origin
      // let /me decide whether the revoked sessions included this token.
      const s = account.store.getState()
      if (usingDomain(account, change.domain)) s.expireSession()
      else if (result.signed_out > 0) await s.checkSession()
    }
    if (active()) return result
  } catch (error) {
    // The hidden admin routes can answer 404 when admin access has been
    // revoked. A rejected password alone is not evidence of a revoked token.
    if (sameSession() && [401, 404].includes(statusOf(error) ?? 0))
      await account.store.getState().checkSession()
    throw error
  }
}
