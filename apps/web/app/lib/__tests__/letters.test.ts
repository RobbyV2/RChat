import { describe, expect, test } from 'bun:test'
import { parseAddress, parseAddressList } from '../letters/address'
import { getsChain, replyDraft } from '../letters/compose'
import { deleteDraft, draftKey, loadDraft, saveDraft, type StorageLike } from '../letters/drafts'
import { LetterMailbox } from '../letters/mailbox'
import type { LetterDraft } from '../letters/types'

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
})

describe('letter drafts', () => {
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
