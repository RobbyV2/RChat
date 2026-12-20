import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { EncryptedAccessPicker } from '../../components/oauth/encrypted_access'
import type { ApplicationDevice, ConnectedApplication } from '../api/gen'
import { AccountProvider } from '../client/react'
import {
  chatSelection,
  offersEncryptedAccess,
  reviewMatches,
  type ApplicationChoices,
} from '../identity/encrypted_access'
import { changePermission, narrower } from '../identity/grants'
import { testAccount } from './test_account'

const choices: ApplicationChoices = {
  available: true,
  count: 2,
  limit: 3,
  chats: [
    { group_id: 'a', dm_id: 7, peer: 'bob' },
    { group_id: 'b', dm_id: 9, peer: 'eve' },
  ],
}

function picker(options: ApplicationChoices, selected: string[] = [], editing = false) {
  return renderToStaticMarkup(
    <AccountProvider session={testAccount('alice')}>
      <EncryptedAccessPicker
        choices={options}
        selected={selected}
        editing={editing}
        send
        change={() => {}}
      />
    </AccountProvider>
  )
}

test('only selected live encrypted DMs go into a new signed selection', () => {
  const empty = picker(choices)
  expect(empty).toContain('Everyone in those chats will see it.')
  expect(empty).toContain('send messages as you')
  expect(empty).toContain('3 of 3')
  expect(empty).toContain('bob')
  expect(empty).toContain('eve')
  expect(empty).not.toContain('checked=""')
  expect(chatSelection(choices, []).kind).toBe('blocked')
  expect(chatSelection(choices, ['b'])).toEqual({
    kind: 'ready',
    groups: [{ group_id: 'b', channels: [] }],
  })
  expect(chatSelection(choices, ['b', 'gone']).kind).toBe('blocked')
  expect(chatSelection(choices, ['gone'], true).kind).toBe('blocked')
  expect(picker(choices, ['gone'], true)).toContain('unavailable')
})

test('an unapproved device defers the review and a full account can remove an existing device', () => {
  const elsewhere = { ...choices, available: false }
  const atCap = { ...choices, count: 3 }
  expect(chatSelection(elsewhere, ['a']).kind).toBe('deferred')
  expect(picker(elsewhere)).toContain('within 24 hours')
  expect(picker(elsewhere)).not.toContain('bob')
  expect(chatSelection(atCap, ['b']).kind).toBe('blocked')
  expect(picker(atCap)).toContain('Remove one first.')
  expect(picker(atCap)).not.toContain('type="checkbox"')
  expect(chatSelection(atCap, ['a'], true).kind).toBe('ready')
  expect(chatSelection(atCap, [], true)).toEqual({ kind: 'ready', groups: [] })
  expect(picker(atCap, [], true)).toContain('Removing all chats revokes')
})

test('a pending review must match this grant and an edit must match the active device', () => {
  const application = {
    id: 'pixel',
    name: 'Pixel Board',
    paused: false,
    created_at: 1,
    description: null,
    homepage_url: null,
    icon_color: null,
    icon_kind: 'identicon',
    owners: [],
    privacy_url: null,
    rev: 1,
    run_with: null,
    terms_url: null,
    verified: false,
  } satisfies ConnectedApplication['application']
  const review: ApplicationDevice = {
    application,
    keys: { device_id: 'device', history_pub: 'history', signature_pub: 'signature' },
    send: false,
    review_until: 200,
    chat_list: null,
  }
  const grant = { application, e2ee_device_id: null, encrypted_review_until: 200 }
  expect(reviewMatches(grant, review)).toBe(true)
  expect(reviewMatches(grant, { ...review, review_until: 201 })).toBe(false)
  expect(reviewMatches(grant, { ...review, application: { ...application, name: 'Other' } })).toBe(
    false
  )
  const active = {
    ...review,
    review_until: null,
    chat_list: { list: { at: 10, seq: 1, groups: [] }, sig: 'signature' },
  }
  expect(reviewMatches(grant, active)).toBe(false)
  expect(reviewMatches({ ...grant, e2ee_device_id: 'device' }, active)).toBe(true)
  expect(reviewMatches({ ...grant, e2ee_device_id: 'other' }, active)).toBe(false)
})

test('turning off encrypted read removes dependent sending permission from a grant', () => {
  const grant = {
    scopes: ['openid', 'profile', 'encrypted.read', 'encrypted.send'],
    servers: [],
    joins: [],
  }
  const kept = changePermission(grant.scopes, grant.scopes, 'encrypted.read', false)
  expect(kept).toEqual(['openid', 'profile'])
  expect(changePermission(grant.scopes, kept, 'encrypted.send', true)).toEqual(kept)
  expect(narrower(grant, { ...grant, scopes: [...kept, 'encrypted.send'] }).scopes).toEqual(kept)
})

test('only confidential authorization code clients on enabled sites can add encrypted access', () => {
  const site = { e2ee: true, application_encrypted_access: true, oauth_provider: true }
  const app = { name: 'Reader', client_type: 'confidential', grant_types: ['authorization_code'] }
  expect(offersEncryptedAccess(site, app)).toBe(true)
  for (const key of Object.keys(site))
    expect(offersEncryptedAccess({ ...site, [key]: false }, app)).toBe(false)
  expect(offersEncryptedAccess({ e2ee: true }, app)).toBe(false)
  expect(offersEncryptedAccess(site, { ...app, client_type: 'public' })).toBe(false)
  expect(offersEncryptedAccess(site, { ...app, grant_types: ['device_code'] })).toBe(false)
})
