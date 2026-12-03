import { describe, expect, test } from 'bun:test'
import { missingLine } from '../onboarding_text'

describe('what is left to join', () => {
  test('reads as one plain line each, with the time left', () => {
    const now = 1_000_000_000
    const at = (secs: number) => Math.floor(now / 1000) + secs
    expect(missingLine({ kind: 'account_age', ready_at: at(2 * 86_400 + 4 * 3600) }, now)).toBe(
      'Your account needs to be older. 2 days 4 hours to go.'
    )
    expect(missingLine({ kind: 'member_time', ready_at: at(90) }, now)).toBe(
      'You need to be in the server a little longer. 2 minutes to go.'
    )
    expect(missingLine({ kind: 'member_time', ready_at: at(3600) }, now)).toContain('1 hour to')
    expect(missingLine({ kind: 'approval' })).toBe('Waiting for a moderator')
    expect(missingLine({ kind: 'held' })).toBe('A moderator has to let you in')
    expect(missingLine({ kind: 'something_new' })).toBeNull()
  })
})
