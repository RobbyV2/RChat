import { describe, expect, test } from 'bun:test'
import { inChannel, markSeen, onlyYouEmpty, SHOWN, takeNotices, unseenNotices } from '../only_you'
import type { Notice } from '../types'

const notice = (id: number, channel: number | null, seen = false): Notice => ({
  id,
  server: 'club',
  channel_id: channel,
  kind: 'automation',
  spans: null,
  text: `n${id}`,
  jump: null,
  created_at: id,
  seen,
})

describe('replies only you see', () => {
  test('a channel shows its unseen notices oldest first, the newest twenty', () => {
    const list = Array.from({ length: SHOWN + 3 }, (_, i) => notice(i + 1, 7))
    const o = takeNotices(onlyYouEmpty(), [...list, notice(99, 8), notice(100, 7, true)])
    const shown = inChannel(o, 7)
    expect(shown.length).toBe(SHOWN)
    expect(shown[0].id).toBe(4)
    expect(shown.at(-1)?.id).toBe(SHOWN + 3)
    expect(inChannel(o, 8).map(n => n.id)).toEqual([99])
    expect(unseenNotices(o)[0].id).toBe(99)
    expect(o.loaded).toBe(true)
  })

  test('dismissing marks seen, and a notice that arrives again replaces the old one', () => {
    const o = takeNotices(onlyYouEmpty(), [notice(1, 7), notice(2, 7)])
    const after = markSeen(o, [1, 42])
    expect(inChannel(after, 7).map(n => n.id)).toEqual([2])
    expect(unseenNotices(after).map(n => n.id)).toEqual([2])
    expect(takeNotices(after, [{ ...notice(2, 7), text: 'again' }]).items[2].text).toBe('again')
  })
})
