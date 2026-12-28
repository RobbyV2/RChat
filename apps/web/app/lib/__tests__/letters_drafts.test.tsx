import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterDrafts } from '../../components/letters/mail_drafts'
import { AccountProvider } from '../client/react'
import {
  deleteDraft,
  draftCount,
  draftKey,
  draftRevision,
  draftStorage,
  listDrafts,
  loadDraft,
  matchesDraft,
  saveDraft,
  unchangedDraft,
  type StorageLike,
} from '../letters/drafts'
import { controlHasTip } from './helpers/control_markup'
import { testAccount } from './test_account'

const home = 'https://a.test:8443'
const key = (id: string) => draftKey(home, 'Alice', id)
const letter = {
  subject: 'Café plans',
  body: 'Private paragraph',
  to: ['bob@'],
  cc: ['jules'],
  bcc: ['private-person'],
}
const reply = { ...letter, parent: 'm1', cid: 'c1', subject: 'Directions' }

class Memory implements StorageLike {
  readonly data = new Map<string, string>()
  getItem(key: string) {
    return this.data.get(key) ?? null
  }
  setItem(key: string, value: string) {
    this.data.set(key, value)
  }
  removeItem(key: string) {
    this.data.delete(key)
  }
}

describe('hosted drafts in this login', () => {
  test('new, reply and reply all retain distinct envelopes and sort by last edit', () => {
    const storage = new Memory()
    expect(saveDraft(storage, key('new'), letter, 1)).toBe(true)
    expect(saveDraft(storage, key('all:m1'), reply, 3)).toBe(true)
    expect(saveDraft(storage, key('m1'), { ...reply, cc: [] }, 2)).toBe(true)
    expect(saveDraft(storage, key('new'), letter, 4)).toBe(true)
    const list = listDrafts(storage, home, 'alice')
    expect(list.incomplete).toBe(false)
    expect(list.rows.map(row => row.draftId)).toEqual(['new', 'all:m1', 'm1'])
    expect(list.rows[0].draft).toMatchObject(letter)
    expect(list.rows[1].draft).toMatchObject(reply)
    expect(list.rows[2].draft.cc).toEqual([])
    expect(draftCount(storage, home, 'bob')).toBe(0)
    expect(draftCount(storage, 'https://a.test', 'alice')).toBe(0)
    expect(deleteDraft(storage, key('all:m1'), list.rows[1].draft)).toBe(true)
    expect(draftCount(storage, home, 'alice')).toBe(2)
    expect(loadDraft(storage, key('m1'))).toMatchObject({ ...reply, cc: [] })
  })

  test('profile drafts use independent opaque slots and refresh after edits without a count change', () => {
    const storage = draftStorage(new Memory(), new AbortController().signal)
    const id = 'to:' + 'ab'.repeat(16)
    const slot = key(id)
    const revisions = draftRevision(storage)
    const changes: number[] = []
    const stop = revisions.subscribe(() => changes.push(revisions.get()))
    expect(saveDraft(storage, slot, letter, 1)).toBe(true)
    expect(saveDraft(storage, slot, { ...letter, subject: 'Edited' }, 2)).toBe(true)
    expect(saveDraft(storage, slot, reply, 3)).toBe(false)
    expect(saveDraft(storage, key('to:bob%40example.test'), letter, 4)).toBe(false)
    expect(saveDraft(storage, key('to:12345'), letter, 5)).toBe(false)
    expect(loadDraft(storage, key('new'))).toBeNull()
    const { rows } = listDrafts(storage, home, 'alice')
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({ draftId: id, draft: { subject: 'Edited' } })
    expect(deleteDraft(storage, slot, rows[0].draft)).toBe(true)
    expect(draftCount(storage, home, 'Alice')).toBe(0)
    stop()
    expect(changes).toEqual([1, 2, 3])
  })

  test('a changed record cannot be resumed or discarded even within a single clock tick', () => {
    const storage = new Memory()
    saveDraft(storage, key('m1'), reply, 1)
    const before = loadDraft(storage, key('m1'))!
    saveDraft(storage, key('m1'), { ...reply, bcc: ['changed'] }, 1)
    expect(unchangedDraft(storage, key('m1'), before)).toBeNull()
    expect(deleteDraft(storage, key('m1'), before)).toBe(false)
    expect(loadDraft(storage, key('m1'))?.bcc).toEqual(['changed'])
    storage.removeItem = () => {}
    expect(deleteDraft(storage, key('m1'))).toBe(false)
    expect(draftCount(storage, home, 'alice')).toBe(1)
  })

  test('one handoff store can serve simultaneous logins without mixing data or late edits', () => {
    const storage = new Memory()
    const a = new AbortController()
    const b = new AbortController()
    const first = draftStorage(storage, a.signal)
    const next = draftStorage(storage, b.signal)
    expect(saveDraft(first, key('m1'), reply, 10)).toBe(true)
    expect(draftCount(draftStorage(storage, a.signal), home, 'Alice')).toBe(1)
    expect(draftCount(next, home, 'Alice')).toBe(0)
    expect(saveDraft(next, key('m1'), { ...reply, body: 'Another login' }, 20)).toBe(true)
    expect(loadDraft(first, key('m1'))?.body).toBe(reply.body)
    a.abort()
    expect([...storage.data.values()].join('')).not.toContain(reply.body)
    expect(loadDraft(first, key('m1'))).toBeNull()
    expect(saveDraft(first, key('m1'), reply, 30)).toBe(false)
    expect(deleteDraft(first, key('m1'))).toBe(false)
    expect(loadDraft(next, key('m1'))?.body).toBe('Another login')
    storage.removeItem = () => {
      throw new Error('Storage disabled')
    }
    b.abort()
    const third = draftStorage(storage, new AbortController().signal)
    expect(draftCount(third, home, 'Alice')).toBe(0)
  })

  test('rejects private modes and malformed addresses without overwriting a plain draft', () => {
    const storage = new Memory()
    saveDraft(storage, key('new'), letter, 1)
    for (const edit of [
      { sealed: true },
      { forward: true },
      { snapshots: [{}] },
      { mixedSalt: 'salt' },
      { send_at: 1 },
      { files: ['private'] },
      { to: ['p2p:contact'] },
      { cc: ['P2P~blind'] },
      { bcc: ['blind:name'] },
      { to: ['bob;eve'] },
      { bcc: ['@p2p:contact'] },
      { cid: 'c1' },
      { body: 'x'.repeat(200_001) },
    ]) {
      expect(saveDraft(storage, key('new'), { ...letter, ...edit }, 2)).toBe(false)
    }
    for (const id of ['scheduled:m1', 'forward:m1', 'm2', 'new', 'all:m2', 'all:../elsewhere'])
      expect(saveDraft(storage, key(id), reply, 2)).toBe(false)
    expect(saveDraft(storage, key('m1'), letter, 2)).toBe(false)
    expect(loadDraft(storage, key('new'))?.updatedAt).toBe(1)
  })

  test('rejects records copied from another slot, including forged recipient and context fields', () => {
    const storage = new Memory()
    saveDraft(storage, key('m1'), reply, 10)
    const good = loadDraft(storage, key('m1'))!
    for (const extra of [
      { id: draftKey(home, 'eve', 'm1') },
      { parent: 'm2' },
      { cid: '../bad' },
      { sealed: true },
      { forwardAsText: true },
      { bcc: ['p2p:contact'] },
      { body: 1 },
      { to: [17] },
      { updatedAt: 1e25 },
    ]) {
      storage.setItem(key('m1'), JSON.stringify({ ...good, ...extra }))
      expect(loadDraft(storage, key('m1'))).toBeNull()
      expect(listDrafts(storage, home, 'alice')).toEqual({ rows: [], incomplete: true })
    }
    storage.setItem(key('new'), JSON.stringify(good))
    expect(loadDraft(storage, key('new'))).toBeNull()
  })

  test('storage failures never advertise a write or create a phantom row', () => {
    const storage = new Memory()
    storage.setItem = () => {}
    expect(saveDraft(storage, key('m1'), reply, 10)).toBe(false)
    expect(draftCount(storage, home, 'alice')).toBe(0)
    storage.getItem = () => {
      throw new Error('Storage disabled')
    }
    expect(listDrafts(storage, home, 'alice')).toEqual({ rows: [], incomplete: true })
  })

  test('search covers subject, To and Cc, including partial addresses, without matching Bcc or the body', () => {
    const storage = new Memory()
    saveDraft(storage, key('new'), letter, 10)
    const draft = loadDraft(storage, key('new'))!
    expect(matchesDraft(draft, ' CAFe  Jules  bob@ ')).toBe(true)
    expect(matchesDraft(draft, 'private-person')).toBe(false)
    expect(matchesDraft(draft, 'paragraph')).toBe(false)
  })
})

test('Drafts offers named actions and safe summaries only to the active account', () => {
  const owner = testAccount('alice', home)
  const storage = draftStorage(new Memory(), owner.lifetime.sessionMark())
  const render = (account = 'alice', origin = home, busy = false) =>
    renderToStaticMarkup(
      <AccountProvider session={owner}>
        <LetterDrafts
          account={account}
          home={origin}
          storage={storage}
          busy={busy}
          onClose={() => {}}
          onResume={() => {}}
        />
      </AccountProvider>
    )
  const empty = render()
  expect(empty).toMatch(/data-empty-state=""[^>]*\bp-0\b/)
  expect(empty).toContain('No drafts yet')
  saveDraft(storage, key('new'), { ...letter, to: [], cc: [] }, 5)
  saveDraft(storage, key('all:m1'), reply, 10)
  const html = render()
  expect(html.indexOf('Directions')).toBeLessThan(html.indexOf('Café plans'))
  for (const text of [
    'Reply all',
    'Blind copies only',
    'bob@',
    'Search drafts',
    'Resume draft',
    '<time',
  ])
    expect(html).toContain(text)
  expect(controlHasTip(html, 'Back to letters')).toBe(true)
  expect(controlHasTip(html, 'Delete draft')).toBe(true)
  expect(html).not.toContain(letter.bcc[0])
  expect(html).not.toContain(letter.body)
  expect(html).not.toContain('Delete permanently')
  expect(render('alice', home, true)).toContain('Opening the original conversation')
  expect(render('other')).toBe('')
  expect(render('alice', 'https://a.test')).toBe('')
  const other = testAccount('alice', home)
  const otherView = renderToStaticMarkup(
    <AccountProvider session={other}>
      <LetterDrafts
        account="alice"
        home={home}
        storage={storage}
        onClose={() => {}}
        onResume={() => {}}
      />
    </AccountProvider>
  )
  expect(otherView).toBe('')
  owner.lifetime.endSession()
  expect(render()).not.toContain('Directions')
})
