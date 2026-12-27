import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AddDomain, DomainActions, DomainReview } from '../../components/admin/domain_actions'
import {
  applyDomainChange,
  canVerify,
  domainContext,
  domainLock,
  domainProposal,
  domainUnchanged,
  type Domain,
} from '../admin/domain_actions'
import { ops } from '../asks'
import { ApiError } from '../api'
import { AccountProvider } from '../client/react'
import { Secret } from '../secret'
import { me } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const domain: Domain = {
  id: 17,
  host: 'staff.example.org:8443',
  primary: false,
  label: 'Staff',
  listed: true,
  source: 'env',
  state: 'active',
  sessions: 3,
  accounts: 84,
  checked_at: null,
  verified_at: null,
  created_at: 1,
  forced: false,
  signup_profile: null,
  cap_profile: null,
  cap_profile_id: null,
  signin_rule: 'any',
  overrides: [],
}

const session = (admin = true) => {
  const account = testAccount('root', 'https://' + domain.host)
  const state = {
    me: me('root', { is_site_admin: admin }),
    guest: false,
    token: Secret.of('test'),
    adminPage: { section: 'domains' as const, item: String(domain.id), row: null },
  }
  Object.assign(account.store.getInitialState(), state)
  account.store.setState(state)
  account.api.send = async () => {
    throw new Error('Unexpected request')
  }
  return account
}

test('the reviewed domain fields and the proof bind the exact same change', () => {
  const add = domainProposal(null, 'Bücher.Example.:8443', 'Team "A"', false)
  const clear = domainProposal(domain, '', '', true)
  const unlist = domainProposal(domain, '', 'Staff', false)
  if (typeof add === 'string' || typeof clear === 'string' || typeof unlist === 'string')
    throw new Error('Expected valid domain edits')
  expect(add).toEqual({
    kind: 'add',
    fields: { host: 'xn--bcher-kva.example:8443', label: 'Team "A"', listed: false },
  })
  expect(domainContext(add)).toBe(
    JSON.stringify(['add', 'xn--bcher-kva.example:8443', 'Team "A"', false])
  )
  expect(clear).toEqual({ kind: 'edit', domain, fields: { label: '' } })
  expect(domainContext(clear)).toBe('["edit","17","",null]')
  expect(domainContext(unlist)).toBe('["edit","17",null,false]')
  expect(domainContext({ kind: 'disable', domain })).toBe('["disable","17","sign_out"]')
  expect(domainContext({ kind: 'check', domain })).toBe('["check","17"]')
  expect(typeof domainProposal(domain, '', 'Staff', true)).toBe('string')
})

test('a domain cap binds the selected ID or explicit removal to the reviewed change', () => {
  const selected = domainProposal(domain, '', 'Staff', true, { id: 8, name: 'School' })
  const capped = { ...domain, cap_profile_id: 8, cap_profile: 'School' }
  const clear = domainProposal(capped, '', 'Staff', true, null)
  const rename = domainProposal(capped, '', 'Teachers', true)
  if (
    typeof selected === 'string' ||
    selected.kind !== 'edit' ||
    typeof clear === 'string' ||
    typeof rename === 'string'
  )
    throw new Error('Expected valid cap changes')
  expect(selected.fields).toEqual({ cap_profile: 8 })
  expect(domainContext(selected)).toBe('["edit","17",null,null,8]')
  expect(domainContext(clear)).toBe('["edit","17",null,null,null]')
  expect(domainContext(rename)).toBe('["edit","17","Teachers",null]')
  expect(domainUnchanged(selected, capped)).toBe(false)
  expect(typeof domainProposal(domain, '', 'Staff', true, { id: 0, name: 'Invalid' })).toBe(
    'string'
  )
})

test('the pending form refuses URLs, credentials, literals, wildcards and invalid labels', () => {
  for (const host of [
    'https://staff.example.org',
    'user@host',
    'host/path',
    '127.1',
    '[::1]',
    '*.example.org',
    'host:0',
    'host:65536',
  ])
    expect(typeof domainProposal(null, host, '', false)).toBe('string')
  expect(typeof domainProposal(domain, '', 'a'.repeat(101), false)).toBe('string')
  expect(typeof domainProposal(domain, '', 'one\ntwo', false)).toBe('string')
})

test('configuration and primary locks allow an explicit check only on an active address', () => {
  const account = session()
  const render = (row: Domain) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <DomainActions domain={row} refresh={() => {}} />
      </AccountProvider>
    )
  for (const row of [
    { ...domain, primary: true, source: 'primary' },
    { ...domain, source: 'file' },
  ]) {
    expect(domainLock(row)).not.toBeNull()
    const html = render(row)
    expect(html).toContain('Verify domain')
    expect(html).toContain('two hours')
    expect(html).not.toContain('Edit domain')
    expect(html).not.toContain('Disable domain')
  }
  const pending = { ...domain, state: 'pending', source: 'site' }
  expect(canVerify(pending)).toBe(false)
  expect(render(pending)).toContain('Edit domain')
  expect(render(pending)).not.toContain('Verify domain')
  expect(render({ ...domain, state: 'disabled' })).not.toContain('<button')
  expect(render(domain)).toContain('Disable domain')
  const denied = renderToStaticMarkup(
    <AccountProvider session={session(false)}>
      <AddDomain onAdded={() => {}} />
      <DomainActions domain={domain} refresh={() => {}} />
    </AccountProvider>
  )
  expect(denied).toBe('')
})

test('the disable review counts sessions, not accounts, and warns the operator using this address', () => {
  const html = renderToStaticMarkup(
    <AccountProvider session={session()}>
      <DomainReview change={{ kind: 'disable', domain }} />
    </AccountProvider>
  )
  expect(html).toContain('3 sessions')
  expect(html).not.toContain('84 sessions')
  expect(html).toContain('signed out')
  expect(html).toContain(domain.host)
  expect(html).not.toContain('href=')
})

test('a change of address, source, state or session count invalidates the disable review', () => {
  const change = { kind: 'disable' as const, domain }
  expect(domainUnchanged(change, domain)).toBe(true)
  for (const changed of [
    { id: 18 },
    { host: 'other.example.org' },
    { primary: true },
    { state: 'disabled' },
    { source: 'file' },
    { sessions: 4 },
  ])
    expect(domainUnchanged(change, { ...domain, ...changed })).toBe(false)
})

test('verification describes the network request and refuses a pending target before sending', async () => {
  const account = session()
  const review = renderToStaticMarkup(
    <AccountProvider session={account}>
      <DomainReview change={{ kind: 'check', domain }} />
    </AccountProvider>
  )
  expect(review).toContain('HTTPS challenge')
  expect(review).toContain('both addresses')
  expect(review).toContain('two hours')
  expect(review).toContain('clears the previous proof')
  const pending = { ...domain, source: 'site', state: 'pending' }
  await expect(
    applyDomainChange(
      account,
      { kind: 'check', domain: pending },
      { password: 'proof' },
      () => true
    )
  ).rejects.toThrow('Only active configured addresses')
})

test('a hidden admin refusal rechecks the current session without assuming it was revoked', async () => {
  const account = session()
  let checks = 0
  account.store.setState({
    checkSession: async () => {
      checks++
    },
    expireSession: () => {
      throw new Error('Unexpected sign out')
    },
  })
  answerOp(account.api, ops.admin_domain, () => {
    throw new ApiError('Not found', 404)
  })
  await expect(
    applyDomainChange(account, { kind: 'disable', domain }, { password: 'proof' }, () => true)
  ).rejects.toThrow('Not found')
  expect(checks).toBe(1)
})

test('fresh-session shortcuts and stale identity confirmations cannot submit a change', async () => {
  const account = session()
  const change = { kind: 'disable' as const, domain }
  await expect(
    applyDomainChange(account, change, { fresh_session: true }, () => true)
  ).rejects.toThrow('Confirm your identity')
  answerOp(account.api, ops.admin_domain, () => ({ ...domain, sessions: 4 }))
  await expect(
    applyDomainChange(account, change, { password: 'proof' }, () => true)
  ).rejects.toThrow('domain changed')
  answerOp(account.api, ops.admin_domain, () => {
    account.lifetime.endSession()
    return domain
  })
  expect(
    await applyDomainChange(account, change, { password: 'proof' }, () => true)
  ).toBeUndefined()
})
