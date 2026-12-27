import { describe, expect, test } from 'bun:test'
import { hostedAddresses, parseAddress, parseAddressList } from '../letters/address'
import { getsChain, hostedReply, replyDraft } from '../letters/compose'
import { lettersService, threadView, type RemoteLetterThread } from '../letters/remote'
import { deleteDraft, draftKey, loadDraft, saveDraft, type StorageLike } from '../letters/drafts'
import { LetterMailbox } from '../letters/mailbox'
import { recipientsVisibleTo } from '../letters/view'
import type { LetterDraft } from '../letters/types'
import { sendTo } from '../asks'
import type { Api } from '../api'
import { ops } from '../api/gen'

const draft = (to: string[], body = 'hello'): LetterDraft => ({
  to,
  cc: [],
  bcc: [],
  subject: 'Plan',
  body,
})

class Memory implements StorageLike {
  values = new Map<string, string>()
  getItem(key: string) {
    return this.values.get(key) ?? null
  }
  setItem(key: string, value: string) {
    this.values.set(key, value)
  }
  removeItem(key: string) {
    this.values.delete(key)
  }
}

describe('letter addresses', () => {
  test('local names, qualified names and P2P contacts become normalized chips', () => {
    expect(parseAddress('@Bob', 'a.test')).toMatchObject({ value: 'bob@a.test', valid: true })
    expect(parseAddress('Alice@B.TEST', 'a.test')).toMatchObject({
      value: 'alice@b.test',
      valid: true,
    })
    expect(parseAddress('p2p:Ab_12', 'a.test')).toMatchObject({
      value: 'p2p:Ab_12',
      p2p: true,
      valid: true,
    })
    expect(parseAddress('bad address', 'a.test').valid).toBe(false)
  })

  test('lists split on whitespace and punctuation without duplicating a recipient', () => {
    expect(parseAddressList('Bob, bob@a.test\ncarol@b.test', 'a.test').map(x => x.value)).toEqual([
      'bob@a.test',
      'carol@b.test',
    ])
  })

  test('hosted recipients use local usernames and reserve qualification for remote delivery', () => {
    expect(hostedAddresses('Bob, @Bob@a.test:3800; eve@b.test', 'http://A.test:3800')).toEqual({
      values: ['bob', 'eve@b.test'],
      error: null,
    })
    expect(hostedAddresses('bob@a.test', 'https://a.test:3100').values).toEqual(['bob@a.test'])
    expect(hostedAddresses('bob@', 'https://a.test').error).not.toBeNull()
    expect(hostedAddresses('bob@a.test:99999', 'https://a.test').error).not.toBeNull()
    expect(hostedAddresses('p2p:Ab_12', 'https://a.test').error).not.toBeNull()
  })
})

describe('letter compose and visibility', () => {
  test('reply all excludes BCC and never reveals the private envelope', () => {
    const mailbox = new LetterMailbox()
    const sent = mailbox.send('alice@a.test', {
      ...draft(['bob@a.test']),
      cc: ['carol@a.test'],
      bcc: ['dana@a.test'],
    })
    const bob = mailbox.view('bob@a.test', sent.cid)!
    const dana = mailbox.view('dana@a.test', sent.cid)!
    const alice = mailbox.view('alice@a.test', sent.cid)!
    expect(bob.nodes[0].bcc).toBeNull()
    expect(dana.nodes[0].bcc).toEqual(['dana@a.test'])
    expect(alice.nodes[0].bcc).toEqual(['dana@a.test'])
    expect(mailbox.replyDraft('bob@a.test', sent.message.id)).toMatchObject({
      to: ['alice@a.test'],
      cc: ['carol@a.test'],
    })
  })

  test('a BCC recipient falls back from Reply all and gets a warning', () => {
    const mailbox = new LetterMailbox()
    const sent = mailbox.send('alice@a.test', { ...draft(['bob@a.test']), bcc: ['dana@a.test'] })
    const reply = mailbox.replyDraft('dana@a.test', sent.message.id)
    expect(reply.to).toEqual(['alice@a.test'])
    expect(reply.cc).toEqual([])
    expect(reply.warnings).toEqual(['bcc'])
    expect(reply.fellBack).toBe(true)
  })

  test('replying to an earlier message creates a branch and shares only the path to that message', () => {
    const mailbox = new LetterMailbox()
    const root = mailbox.send('alice@a.test', draft(['bob@a.test']))
    const later = mailbox.reply('bob@a.test', root.message.id, 'reply', { body: 'later' })
    const branch = mailbox.reply('alice@a.test', root.message.id, 'reply', {
      to: ['carol@a.test'],
      body: 'separate branch',
    })
    const carol = mailbox.view('carol@a.test', branch.cid)!
    expect(carol.roots).toEqual([root.message.id])
    expect(carol.nodes.map(x => x.id)).toEqual([root.message.id, branch.message.id])
    expect(carol.nodes.map(x => x.id)).not.toContain(later.message.id)
    expect(carol.nodes[1].added).toEqual(['carol@a.test'])
    expect(
      getsChain(root.message, 'alice@a.test', { to: ['carol@a.test'], cc: [], bcc: [] })
    ).toEqual(['carol@a.test'])
  })

  test('reply defaults drop people who left, are blocked or cannot be reached', () => {
    const mailbox = new LetterMailbox()
    const sent = mailbox.send('alice@a.test', {
      ...draft(['bob@a.test']),
      cc: ['carol@a.test', 'dana@a.test'],
    })
    const result = replyDraft({
      actor: 'bob@a.test',
      parent: sent.message,
      holding: { via: 'to' },
      threadLeft: false,
      left: new Set(['carol@a.test']),
      blocked: new Set(['dana@a.test']),
    })
    expect(result.to).toEqual(['alice@a.test'])
    expect(result.cc).toEqual([])
    expect(result.dropped).toEqual([
      { addr: 'carol@a.test', reason: 'left' },
      { addr: 'dana@a.test', reason: 'blocked' },
    ])
    expect(result.warnings).toEqual(['dropped'])
  })

  test('replying from a chain copy warns before exposing that the copy was received', () => {
    const mailbox = new LetterMailbox()
    const root = mailbox.send('alice@a.test', draft(['bob@a.test']))
    const reply = mailbox.reply('bob@a.test', root.message.id, 'reply', {
      to: ['carol@a.test'],
      body: 'hello Carol',
    })
    const draftForCarol = mailbox.replyDraft('carol@a.test', root.message.id)
    expect(draftForCarol.warnings).toEqual(['not_recipient'])
    expect(draftForCarol.to).toEqual(['alice@a.test', 'bob@a.test'])
    expect(mailbox.view('carol@a.test', reply.cid)?.nodes.map(x => x.via)).toEqual(['chain', 'to'])
  })

  test('a recipient added to a reply gets the path but does not see later branches', () => {
    const mailbox = new LetterMailbox()
    const root = mailbox.send('alice@a.test', draft(['bob@a.test']))
    const branch = mailbox.reply('bob@a.test', root.message.id, 'reply', {
      to: ['carol@a.test'],
      body: 'welcome',
    })
    const carol = mailbox.view('carol@a.test', branch.cid)!
    expect(carol.nodes.map(x => x.body)).toEqual(['hello', 'welcome'])
    expect(carol.nodes[0].via).toBe('chain')
    expect(carol.nodes[1].via).toBe('to')
  })

  test('recipient changes are visible relative to the message being answered', () => {
    const mailbox = new LetterMailbox()
    const root = mailbox.send('alice@a.test', { ...draft(['bob@a.test']), cc: ['carol@a.test'] })
    const reply = mailbox.reply('bob@a.test', root.message.id, 'all', {
      to: ['alice@a.test', 'dana@a.test'],
    })
    const view = mailbox.view('dana@a.test', reply.cid)!
    expect(view.nodes.at(-1)?.added).toEqual(['dana@a.test'])
    expect(view.participants).toContain('carol@a.test')
  })

  test('marked messages disappear from the holder view only', () => {
    const mailbox = new LetterMailbox()
    const sent = mailbox.send('alice@a.test', draft(['bob@a.test']))
    const bobHolding = mailbox.data.holdings.get('bob@a.test')!.get(sent.message.id)!
    bobHolding.hidden = true
    expect(mailbox.view('bob@a.test', sent.cid)!.nodes).toEqual([])
    expect(mailbox.view('alice@a.test', sent.cid)!.nodes).toHaveLength(1)
  })

  test('hidden ancestors become gaps in the timeline, recipient changes and shared path', () => {
    const box = new LetterMailbox()
    const root = box.send('alice', { ...draft(['bob']), cc: ['carol'] })
    const child = box.reply('bob', root.message.id, 'reply', { body: 'One branch' })
    box.data.holdings.get('bob')!.get(root.message.id)!.hidden = true
    const view = box.view('bob', root.cid)!
    expect(view.roots).toEqual([child.message.id])
    expect(view.nodes[0]).toMatchObject({ depth: 0, dropped: [], added: [] })
    expect(recipientsVisibleTo(box.data, 'bob', root.message.id)).toEqual([])
    expect(() => box.reply('bob', root.message.id)).toThrow('message')
    const fork = box.reply('bob', child.message.id, 'reply', { to: ['dana'] })
    expect(fork.shared).toEqual([child.message.id])
    expect(box.view('dana', root.cid)?.participants).not.toContain('carol')
  })
})

describe('letter drafts', () => {
  test('a silent storage failure never reports an old draft as the current edit', () => {
    const storage = new Memory()
    const key = draftKey('https://a.test', 'Alice', 'new')
    expect(saveDraft(storage, key, draft(['bob']), 12)).toBe(true)
    storage.setItem = () => {}
    storage.removeItem = () => {}
    expect(saveDraft(storage, key, draft(['bob'], 'edited'), 13)).toBe(false)
    expect(deleteDraft(storage, key)).toBe(false)
    expect(loadDraft(storage, key)?.body).toBe('hello')
  })

  test('drafts are account and instance scoped and validated on read', () => {
    const storage = new Memory()
    const key = draftKey('https://a.test', 'Alice', 'new')
    expect(saveDraft(storage, key, { ...draft(['bob@a.test']), body: 'draft' }, 12)).toBe(true)
    expect(loadDraft(storage, key)).toMatchObject({
      v: 1,
      subject: 'Plan',
      body: 'draft',
      updatedAt: 12,
    })
    expect(loadDraft(storage, draftKey('https://b.test', 'Alice', 'new'))).toBeNull()
    storage.setItem(key, '{"v":1,"to":[]}')
    expect(loadDraft(storage, key)).toBeNull()
    expect(deleteDraft(storage, key)).toBe(true)
    expect(loadDraft(storage, key)).toBeNull()
  })
})

describe('hosted Letters', () => {
  const thread: RemoteLetterThread = {
    cid: 't1',
    subject: 'Plan',
    folder: 'archive',
    pinned: false,
    muted: false,
    snooze_until: null,
    follow_up_at: null,
    unread: 1,
    messages: [
      {
        id: 'm1',
        cid: 't1',
        sealed: null,
        mixed_salt: null,
        parent: null,
        author: 'alex@b.test',
        from: 'alex@b.test',
        to: ['bob@a.test', 'alice'],
        cc: ['eve@b.test'],
        subject: 'Plan',
        body: 'Meet tomorrow?',
        ts: 123,
        reasons: 'to',
        read: false,
        hidden: false,
        request: false,
      },
    ],
  }

  test('a reply goes to the author, while reply all omits this account and handles own posts', () => {
    const node = threadView(thread).nodes[0]
    const respond = (account: string, mode: 'reply' | 'all') =>
      hostedReply('https://a.test', account, thread.cid, node, mode)
    expect(respond('bob', 'reply')).toMatchObject({ to: ['alex@b.test'], cc: [], bcc: [] })
    expect(respond('bob', 'all')).toMatchObject({
      to: ['alex@b.test', 'alice'],
      cc: ['eve@b.test'],
      bcc: [],
      parent: 'm1',
      cid: thread.cid,
    })
    expect(respond('alex@b.test', 'reply')).toMatchObject({ to: ['bob', 'alice'], cc: [] })
  })

  test('a blind copy never labels the sender as a Bcc recipient', () => {
    const node = threadView({ ...thread, messages: [{ ...thread.messages[0], reasons: 'bcc' }] })
      .nodes[0]
    expect(node.bcc).toBeNull()
    expect(hostedReply('https://a.test', 'dana', thread.cid, node, 'all')).toMatchObject({
      to: ['alex@b.test'],
      cc: [],
      bcc: [],
      warnings: ['bcc'],
    })
  })

  test('trash is independent of leaving and recipient changes compare against the actual parent', () => {
    expect(threadView({ ...thread, folder: 'trash' }).youLeft).toBe(false)
    expect(threadView({ ...thread, left: true }).youLeft).toBe(true)
    const root = thread.messages[0]
    const view = threadView({
      ...thread,
      messages: [
        root,
        { ...root, id: 'm2', parent: 'm1', to: ['carol'], hidden: true },
        { ...root, id: 'm3', parent: 'm1', to: ['alice', 'dana'] },
      ],
    })
    expect(view.nodes[1]).toMatchObject({ added: ['dana'], dropped: ['bob@a.test'] })
    expect(view.participants).not.toContain('carol')
  })

  test('visible branches stop at a missing parent, even with out-of-order replies', () => {
    const m = thread.messages[0]
    const view = threadView({
      ...thread,
      messages: [
        { ...m, id: 'a', parent: 'x' },
        { ...m, id: 'x', parent: 'hidden' },
        { ...m, id: 'hidden', hidden: true },
        { ...m, id: 'b', parent: 'x' },
        { ...m, id: 'c', parent: 'b' },
      ],
    })
    expect(view.roots).toEqual(['x'])
    expect(view.branches).toEqual([
      ['x', 'a'],
      ['x', 'b', 'c'],
    ])
    expect(view.nodes.map(n => [n.depth, n.branch])).toEqual([
      [1, 0],
      [0, 0],
      [1, 1],
      [2, 1],
    ])
  })

  test('pin and mute can be cleared and a subsequent page carries its offset and signal', async () => {
    const calls: unknown[][] = []
    const api = {
      call: (...args: unknown[]) => {
        calls.push(args)
        return Promise.resolve({ ok: true })
      },
    } as unknown as Api
    const service = lettersService(request => sendTo({ api }, request))
    const signal = new AbortController().signal
    await service.pin?.('t1', false)
    await service.mute?.('t1', false)
    await service.list('sent', 50, signal)
    expect(calls).toEqual([
      [ops.letters_pin, { path: { cid: 't1' }, body: { value: false } }],
      [ops.letters_mute, { path: { cid: 't1' }, body: { value: false } }],
      [ops.letters_list, { query: { folder: 'sent', offset: 50, limit: 50 }, signal }],
    ])
  })
  test('a Letter reminder updates just one deadline and cancels it with null', async () => {
    const calls: unknown[][] = []
    const api = {
      call: (...args: unknown[]) => {
        calls.push(args)
        return Promise.resolve({ ok: true })
      },
    } as unknown as Api
    const service = lettersService(request => sendTo({ api }, request))
    await service.timer?.('mine', 'snooze_until', 1_800_000_000)
    await service.timer?.('mine', 'follow_up_at', null)
    expect(calls).toEqual([
      [ops.letters_timer, { path: { cid: 'mine' }, body: { snooze_until: 1_800_000_000 } }],
      [ops.letters_timer, { path: { cid: 'mine' }, body: { follow_up_at: null } }],
    ])
  })
})
