import { expect, test } from 'bun:test'
import type { GrantActivity } from '../api/gen'
import {
  activityPage,
  changePermission,
  days,
  mergeActivity,
  messageLink,
  narrower,
  older,
} from '../identity/grants'
import { settingsActions } from '../actions/settings'
const consent = {
  scopes: ['openid', 'profile', 'messages.read', 'servers', 'servers.join'],
  servers: ['art', 'design'],
  joins: ['lobby'],
}
test('an edit is limited to the prior approval, preserves sign-in and never makes joins unrestricted', () => {
  expect(
    narrower(consent, {
      scopes: ['admin', 'servers.join', 'servers'],
      servers: ['secret', 'art'],
      joins: [],
    })
  ).toEqual({ scopes: ['openid', 'profile', 'servers'], servers: ['art'], joins: [] })
  expect(narrower(consent, { ...consent, scopes: ['openid', 'profile'] })).toEqual({
    scopes: ['openid', 'profile'],
    servers: [],
    joins: [],
  })
  expect(narrower({ ...consent, joins: [] }, { ...consent, joins: [] })).toEqual({
    ...consent,
    joins: [],
  })
  expect(changePermission(consent.scopes, consent.scopes, 'openid', false)).toEqual(consent.scopes)
  expect(changePermission(consent.scopes, consent.scopes, 'servers', false)).toEqual(consent.scopes)
  expect(changePermission(consent.scopes, consent.scopes, 'admin', true)).toEqual(consent.scopes)
  expect(changePermission(consent.scopes, consent.scopes, 'messages.read', false)).not.toContain(
    'messages.read'
  )
})
test('activity pages keep a single copy of each write or day count and never restart exhausted pages', () => {
  const write = {
    id: 12,
    at: 3 * 86400,
    action: 'send_thread_message',
    place: 'threads/2',
    target: '176',
  }
  const first: GrantActivity = {
    counts_only: false,
    before: 12,
    next_offset: null,
    reads: [{ day: 1, scope: 'friends', count: 3 }],
    write_counts: [{ day: 2, action: 'add_reaction', place: '', count: 10 }],
    writes: [write],
  }
  expect(activityPage(first)).toEqual({ before: 12, offset: 1 })
  expect(activityPage({ ...first, before: null, next_offset: 100 })).toEqual({
    before: 1,
    offset: 100,
  })
  expect(older(first)).toBe(true)
  const combined = mergeActivity(first, {
    ...first,
    before: null,
    writes: [write, { ...write, id: 11, at: 86400 }],
  })
  expect(older(combined)).toBe(false)
  expect(
    days(combined).map(d => [d.day, d.writes.length, d.reads.length, d.counts.length])
  ).toEqual([
    [3, 1, 0, 0],
    [2, 0, 0, 1],
    [1, 1, 1, 0],
  ])
  expect(messageLink(write)).toBe(176)
  expect(messageLink({ ...write, action: 'delete_message' })).toBeNull()
  expect(messageLink({ ...write, target: 'alice' })).toBeNull()
  expect(messageLink({ ...write, target: '933328901561764482' })).toBeNull()
})
test('grant commands stay out of the command history', () => {
  expect(settingsActions.find(a => a.id === 'apps.connected')?.title).toBe(
    'Open connected applications'
  )
  const actions = settingsActions.filter(a => a.id.startsWith('grant.'))
  expect(actions.map(a => a.id)).toEqual([
    'grant.activity',
    'grant.change',
    'grant.encrypted',
    'grant.sign_out',
    'grant.remove',
  ])
  expect(actions.every(a => a.secret && a.targets?.includes('application_grant'))).toBe(true)
})
