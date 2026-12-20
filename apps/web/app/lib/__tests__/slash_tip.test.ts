import { expect, test } from 'bun:test'
import { defineAction } from '../actions/registry'
import { slashTip, sendSlashesAsText } from '../slash_tip'
import { testAccount } from './test_account'
import { own } from './helpers/fixture'

test('a slash tip never runs an action and the send-as-text choice stays on its account', () => {
  const alice = testAccount('slash-alice')
  const bob = testAccount('slash-bob')
  const key = 'rchat_slash_tip:' + alice.keys.exactAccount()
  own(key, k => localStorage.removeItem(k))
  let hits = 0
  const action = {
    id: 'tip.poll',
    title: 'Create a poll',
    slash: 'vote',
    scope: 'global' as const,
    available: () => true,
    run: () => {
      hits++
    },
  }
  own(defineAction(action), off => off())
  own(
    defineAction({
      ...action,
      id: 'srv.example.welcome',
      slash: undefined,
      title: 'welcome',
      command: { server: 'example' },
      available: c => c.acct === alice,
    }),
    off => off()
  )
  own(defineAction({ ...action, id: 'tip.egg', slash: 'secret', egg: true }), off => off())
  expect(slashTip(alice, '/VOTE private data')).toBe('> Create a poll')
  expect(slashTip(alice, '/welcome')).toBe('> welcome')
  expect(slashTip(bob, '/welcome')).toBeNull()
  for (const text of ['s/old/new', '/vote/else', '/vote-extra', ' /vote', '/secret', '//vote'])
    expect(slashTip(alice, text)).toBeNull()
  sendSlashesAsText(alice)
  expect(slashTip(alice, '/vote')).toBeNull()
  expect(slashTip(bob, '/vote')).toBe('> Create a poll')
  expect(hits).toBe(0)
})
