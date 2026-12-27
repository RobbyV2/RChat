import { afterEach, describe, expect, test } from 'bun:test'
import { blankDraft, changeType, draftKey, openDraft } from '../forum/drafts'
import { currentQuery, listed, queryKey, readQuery, similar, type Card } from '../forum/query'
import { applyPreset, composeTypes, defaultForum, presets, type ForumOptions } from '../forum/rules'
import { b64u } from '../p2p/canonical'
import { forumConfig, forumEdits, forumSave } from '../p2p/chcfg'
import { memoryStorage } from './fixtures'

const key = (n: number) => b64u(new Uint8Array(8).fill(n))
const ch = key(1)
const role = b64u(new Uint8Array(32).fill(2))
const roles = new Set([role])
const tag = { id: key(3), name: 'Help', pos: 0 }
const options: ForumOptions = {
  ...defaultForum,
  posting: 'roles',
  post_roles: [role],
  require_tag: true,
  tags: [tag],
  types: ['discussion', 'question'],
  templates: { question: 'How do I…' },
}
const home = { origin: 'https://one.test', scoped: (key: string) => key }
const owner = { kind: 'peer', account: 'me', identity: 'ik', device: 'one', room: 'chat' } as const
const store = draftKey(home, owner, ch)
afterEach(() => memoryStorage.clear())

describe('forum editor', () => {
  test('cleans draft text, counts code points and removes stale roles before signing', () => {
    const draft = {
      ...options,
      tags: [{ ...tag, name: '  Cafe\u0301  ' }],
      guidelines: 'a\r\nb',
      templates: { question: '🟩'.repeat(2000), discussion: '' },
      post_roles: [key(4), role, role],
      reply_slowmode: -0,
    }
    const next = forumEdits(draft, roles)
    expect(next).toEqual({
      ...options,
      tags: [{ ...tag, name: 'Café' }],
      guidelines: 'a\nb',
      templates: { question: draft.templates.question },
    })
    expect(forumSave(ch, next, forumEdits(next, roles), 0)).toEqual([])
    expect(() => forumEdits({ ...draft, guidelines: 'a'.repeat(4001) }, roles)).toThrow(
      'guidelines'
    )
    expect(() => forumEdits({ ...draft, reply_slowmode: 1.25 }, roles)).toThrow('whole number')
  })

  test('requires distinct names, a member tag and a live posting role', () => {
    const duplicate = { ...tag, id: key(5), name: '  HELP ' }
    expect(() => forumEdits({ ...options, tags: [tag, duplicate] }, roles)).toThrow(
      'different name'
    )
    expect(() => forumEdits({ ...options, tags: [{ ...tag, mod: true }] }, roles)).toThrow(
      'members'
    )
    expect(() => forumEdits(options, new Set())).toThrow('role')
    expect(applyPreset(options, presets.Discussion)).toMatchObject({
      posting: 'roles',
      post_roles: [role],
      require_tag: true,
      tags: [tag],
      templates: options.templates,
    })
    expect(applyPreset(options, presets.Announcements).posting).toBe('moderators')
    expect(
      composeTypes(
        { ...options, types: ['announcement', 'media', 'poll', 'link'] },
        { send: true, moderator: false, roles: [role], id: 'me' },
        false
      )
    ).toEqual(['link'])
  })

  test('independent complete registers merge without overwriting unchanged parts', () => {
    const writes = [
      ...forumSave(ch, defaultForum, options, 10),
      ...forumSave(ch, options, { ...options, guidelines: 'Welcome' }, 1),
      ...forumSave(ch, options, { ...options, votes: 'up' }, 1),
    ].map((content, index) => ({ index, author: 'A', device: 'a', seq: index, content }))
    expect(forumConfig(ch, writes.reverse(), ids => Math.max(...ids))).toEqual({
      ...options,
      guidelines: 'Welcome',
      votes: 'up',
    })
  })
})

describe('forum drafts', () => {
  test('preserves manual edits when switching templates', () => {
    const blank = blankDraft(options)
    expect(changeType(blank, 'question', options).body).toBe(options.templates.question!)
    expect(changeType({ ...blank, body: 'mine' }, 'question', options).body).toBe('mine')
  })

  test('a late post cannot clear another draft or cross an account or channel boundary', () => {
    let current = true
    const first = openDraft(store, () => current)
    const draft = { ...blankDraft(options), title: 'Where?' }
    expect(first.change(draft)).toBeNull()
    const second = openDraft(store, () => true)
    expect(second.initial).toEqual(draft)
    expect(second.change({ ...draft, title: 'When?' })).toBeNull()
    expect(first.change(null)).toContain('changed elsewhere')
    current = false
    expect(first.change(draft)).toContain('no longer open')
    expect(openDraft(store, () => true).initial?.title).toBe('When?')
    expect(openDraft(store, () => false).initial).toBeNull()
    for (const change of [
      { account: 'other' },
      { device: 'two' },
      { identity: 'other' },
      { room: 'r' },
    ])
      expect(draftKey(home, { ...owner, ...change }, ch)).not.toBe(store)
    expect(draftKey(home, owner, key(4))).not.toBe(store)
    expect(draftKey({ ...home, origin: 'http://one.test' }, owner, ch)).not.toBe(store)
  })
})

const card = (id: string, state: Partial<Card['state']> = {}): Card => ({
  id,
  row: null,
  created: 50,
  activity: 100,
  replies: 2,
  score: 2,
  body: 'Café',
  state: {
    title: 'Opening hours',
    author: 'a',
    ptype: 'question',
    tags: [tag.id],
    closed: null,
    locked: false,
    archived: false,
    wiki: false,
    slow: 0,
    pin: null,
    faq: null,
    answer: null,
    ...state,
  },
})
describe('browsing posts', () => {
  test('forum search includes visible post text beyond the card preview', () => {
    const long = { ...card('a'), body: 'First paragraph. '.repeat(15) + 'Winter café' }
    const query = readQuery(new URLSearchParams('q=winter+cafe%CC%81'), options)
    expect(listed([long, card('b')], query, 200)).toEqual([long])
  })

  test('normalizes search, filters stale tags and respects disabled voting', () => {
    const query = readQuery(
      new URLSearchParams({
        tags: [tag.id, 'missing', tag.id].join(','),
        sort: 'top',
        q: 'CAFE\u0301',
        status: 'solved',
      }),
      options
    )
    expect(query.sort).toBe('activity')
    expect(query.tags).toEqual([tag.id])
    expect(currentQuery({ ...query, sort: 'hot' }, defaultForum)).toMatchObject({
      tags: [],
      sort: 'activity',
    })
    expect(readQuery(new URLSearchParams(queryKey(query)), options)).toEqual(query)
    const solved = card('b', { answer: 'r' })
    expect(listed([solved, card('a'), solved], query, 200)).toEqual([solved])
  })

  test('keeps pinned posts in time-limited results and orders FAQ entries independently', () => {
    const pinned = card('a', { pin: 0, archived: true })
    const first = card('c', { faq: 0 })
    const second = card('b', { faq: 1 })
    const cards = [pinned, second, first]
    const query = readQuery(new URLSearchParams('sort=top&window=day'), { ...options, votes: 'up' })
    expect(listed(cards, query, 100000)).toEqual([pinned])
    expect(listed(cards, { ...query, faq: true }, 100000)).toEqual([first, second])
    expect(similar(cards, 'opening')[0].state.faq).not.toBeNull()
  })
})
