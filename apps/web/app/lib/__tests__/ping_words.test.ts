import { expect, test } from 'bun:test'
import { inboxAction } from '../inbox'
import { pingWords } from '../ping_words'

test('a ping says what happened, with the emoji or the role when it is known', () => {
  expect(pingWords('mention')).toBe('mentioned you')
  expect(pingWords('reply')).toBe('replied to you')
  expect(pingWords('reaction')).toBe('reacted to your message')
  expect(pingWords('reaction', '🎉')).toBe('reacted 🎉 to your message')
  expect(pingWords('role')).toBe('mentioned your role')
  expect(pingWords('role', null, 'Mods')).toBe('mentioned @Mods')
  expect(pingWords('everyone')).toBe('mentioned @everyone')
  expect(pingWords('here')).toBe('mentioned @here')
})

test('the inbox uses the same words', () => {
  expect(inboxAction({ kind: 'reaction', emoji: '🎉', role: null })).toBe(
    pingWords('reaction', '🎉')
  )
  expect(inboxAction({ kind: 'role', emoji: null, role: 'Mods' })).toBe('mentioned @Mods')
})
