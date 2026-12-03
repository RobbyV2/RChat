import { describe, expect, test } from 'bun:test'
import {
  OVERRIDE_LINES,
  REPLY_CHOICES,
  REPLY_CHOICE_NOTES,
  choiceOf,
  overridden,
  preferenceOf,
  replyPreference,
  startsMentioning,
} from '../reply_preference'
import { identityReplies } from '../profile_fields'
import { replyPings } from '../p2p/content'
import { replyStartsMentioning } from '../replies'
import type { Message } from '../types'

describe('reply preference', () => {
  test('only the two known values are a preference', () => {
    expect(replyPreference('mention')).toBe('mention')
    expect(replyPreference('no_mention')).toBe('no_mention')
    for (const other of [undefined, null, '', 'none', 'MENTION', 1, true, {}, ['mention']])
      expect(replyPreference(other)).toBeNull()
  })

  test('a reply starts as its author asked, else as the replier last chose', () => {
    expect(startsMentioning('mention', false)).toBe(true)
    expect(startsMentioning('mention', true)).toBe(true)
    expect(startsMentioning('no_mention', true)).toBe(false)
    expect(startsMentioning('no_mention', false)).toBe(false)
    expect(startsMentioning(null, true)).toBe(true)
    expect(startsMentioning(null, false)).toBe(false)
  })

  test('only a choice against what was asked is an override', () => {
    expect(overridden(false, 'mention')).toBe('mention')
    expect(overridden(true, 'no_mention')).toBe('no_mention')
    expect(overridden(true, 'mention')).toBeNull()
    expect(overridden(false, 'no_mention')).toBeNull()
    expect(overridden(true, null)).toBeNull()
    expect(overridden(false, null)).toBeNull()
    // Nothing to choose on your own message.
    expect(overridden(null, 'mention')).toBeNull()
    expect(overridden(null, 'no_mention')).toBeNull()
  })

  test('the settings choice maps to and from the stored preference', () => {
    expect(REPLY_CHOICES.map(c => c.value)).toEqual(['none', 'mention', 'no_mention'])
    for (const c of REPLY_CHOICES) {
      expect(choiceOf(preferenceOf(c.value))).toBe(c.value)
      expect(REPLY_CHOICE_NOTES[c.value].length).toBeGreaterThan(0)
    }
    expect(preferenceOf('none')).toBeNull()
    expect(choiceOf(null)).toBe('none')
  })

  test('copy is plain', () => {
    const lines: string[] = [
      ...Object.values(OVERRIDE_LINES),
      ...Object.values(REPLY_CHOICE_NOTES),
      ...REPLY_CHOICES.map(c => c.label),
    ]
    expect(lines.filter(line => /[\u2013\u2014]/.test(line))).toEqual([])
  })

  test('a hosted reply reads the preference its author carries', () => {
    const by = (reply_preference?: string) =>
      ({ author: { username: 'pat', reply_preference } }) as unknown as Message
    expect(replyStartsMentioning(by('no_mention'), true)).toBe(false)
    expect(replyStartsMentioning(by('mention'), false)).toBe(true)
    expect(replyStartsMentioning(by(), true)).toBe(true)
    expect(replyStartsMentioning(by(), false)).toBe(false)
    expect(replyStartsMentioning(by('later'), true)).toBe(true)
  })

  test("a room profile write says its member's preference beside the name", () => {
    expect(identityReplies({ name: 'Pat', rpref: 'no_mention' })).toBe('no_mention')
    expect(identityReplies({ name: 'Pat', rpref: 'mention', nick: 'P' })).toBe('mention')
    expect(identityReplies({ name: 'Pat' })).toBeNull()
    expect(identityReplies({ name: 'Pat', rpref: 'whisper' })).toBeNull()
    expect(identityReplies({ name: 'Pat', rpref: 7 })).toBeNull()
    expect(identityReplies(null)).toBeNull()
    expect(identityReplies('mention')).toBeNull()
  })

  test('a P2P reply pings unless its sender turned that off', () => {
    expect(replyPings({ body: 'x', reply: 'e' })).toBe(true)
    expect(replyPings({ body: 'x', reply: 'e', noping: true })).toBe(false)
    // Anything but `true` is not the switch.
    for (const noping of [false, 1, 'true', null, {}])
      expect(replyPings({ body: 'x', reply: 'e', noping })).toBe(true)
    expect(replyPings(null)).toBe(true)
  })
})
