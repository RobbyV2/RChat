import { describe, expect, test } from 'bun:test'
import {
  inChannel,
  markSeen,
  noticeGaps,
  onlyYouEmpty,
  SHOWN,
  takeNotices,
  unseenNotices,
} from '../only_you'
import type { Notice } from '../types'
import { testAccount } from './test_account'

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
    expect(takeNotices(after, [notice(1, 7)]).items[1].seen).toBe(true)
  })

  test('a failed dismissal restores only unconfirmed notices, so the recipient can retry', async () => {
    const account = testAccount('reader')
    const { store } = account
    const onlyYou = takeNotices(onlyYouEmpty(), [notice(1, 7), notice(2, 7)])
    store.setState({ onlyYou })
    const saving = Promise.withResolvers<never>()
    account.api.call = () => saving.promise
    const dismiss = store.getState().dismissNotices([1, 2])
    expect(unseenNotices(store.getState().onlyYou)).toHaveLength(0)
    store.setState(s => ({ onlyYou: takeNotices(s.onlyYou, [notice(1, 7, true), notice(3, 7)]) }))
    saving.reject(new TypeError('offline'))
    await dismiss
    expect(unseenNotices(store.getState().onlyYou).map(n => n.id)).toEqual([3, 2])
    account.api.call = (async () => ({ ok: true })) as typeof account.api.call
    await store.getState().dismissNotices([2])
    expect(unseenNotices(store.getState().onlyYou).map(n => n.id)).toEqual([3])
  })

  test('a page inserts unseen replies after ties, deferring only times outside loaded history', () => {
    const kept = takeNotices(onlyYouEmpty(), [
      { ...notice(20, 7), created_at: 1 },
      { ...notice(11, 7), created_at: 2 },
      { ...notice(10, 7), created_at: 2 },
      { ...notice(12, 7), created_at: 3 },
      { ...notice(13, 7), created_at: 4 },
      { ...notice(14, 7), created_at: 5 },
    ])
    const replies = inChannel(kept, 7).map(n => ({ id: n.id, ts: n.created_at }))
    const gaps = (times: number[], older: boolean, newer: boolean) =>
      [...noticeGaps(times, t => t, replies, older, newer)].map(([i, group]) => [
        i,
        group.map(n => n.id),
      ])
    expect(gaps([2, 2, 4], true, true)).toEqual([
      [2, [10, 11, 12]],
      [3, [13]],
    ])
    expect(gaps([2, 2, 4], false, false)).toEqual([
      [0, [20]],
      [2, [10, 11, 12]],
      [3, [13, 14]],
    ])
    expect(gaps([], false, false)).toEqual([[0, [20, 10, 11, 12, 13, 14]]])
    expect(gaps([1, 2, 2, 4, 6], false, false)).toEqual([
      [1, [20]],
      [3, [10, 11, 12]],
      [4, [13, 14]],
    ])
  })
})
