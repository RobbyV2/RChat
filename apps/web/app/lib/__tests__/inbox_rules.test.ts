import { describe, expect, test } from 'bun:test'
import { entryOf, type InboxEntry } from '../inbox'
import {
  classify,
  clearFilter,
  factsOf,
  foldersOf,
  matches,
  placeKey,
  select,
} from '../inbox/mailbox'
import { inboxPreferences, defaults, withMark, type Rule } from '../inbox/prefs'
import { exampleRule, LIMITS, newRule, parseRule, writeRule } from '../inbox/program'
import { user } from './fixtures'

const entry = (id: number, content = 'Deploy new release', over: Partial<InboxEntry> = {}) => ({
  ...entryOf('instance', {
    source: 'ping',
    kind: 'mention',
    id,
    created_at: id,
    expires_at: null,
    actor: user('lee', { display_name: 'Léon' }),
    emoji: null,
    role: null,
    scope: 'c20',
    server: 's',
    server_name: 'Team',
    channel_name: 'general',
    message_id: id,
    thread_root_id: null,
    unread: true,
    media_filename: null,
    content,
  }),
  ...over,
})
const rule = (code = exampleRule, id = 'r1'): Rule => ({ id, name: id, code, enabled: true })
const valid = (code: string) => {
  const parsed = parseRule(code)
  if (!parsed.ok) throw new Error(parsed.message)
  return parsed.program
}
const visible = () => true

describe('Inbox language', () => {
  test('lists and scripts round trip quotes, exclusions, Unicode and ordered actions', () => {
    expect(valid(writeRule(newRule()))).toEqual(newRule())
    const script = String.raw`any
not source peer
sender "Léon" "O\"Brien"
starts "two words"
then
send "I will take a look."
once webhook alerts
once plugin calendar.remind
queue "Check release"
stop`
    const program = valid(script)
    expect(valid(writeRule(program))).toEqual(program)
    expect(matches(factsOf(entry(1)), program)).toBe(true)
    expect(matches(factsOf(entry(2, 'RELEASE notes')), valid(exampleRule))).toBe(true)
    expect(matches(factsOf(entry(2, 'https://site.example/deploy')), valid(exampleRule))).toBe(
      false
    )
  })

  test('invalid data fails closed with a line number', () => {
    for (const action of [
      'send "@here"',
      'send "＠everyone"',
      'send "/command"',
      'send "a\\nb"',
      'send "https://example.org"',
      'send "{{secret}}"',
      'send "hello" extra',
      'webhook "https://example.org/token"',
      'plugin core.send',
      'plugin constructor',
      'once star',
      'once queue Task',
      'send "example.com/path"',
      'send "token=secret"',
      'file "https://example.org/path"',
      'queue "Bearer hidden"',
      'star\nstar',
      'file Inbox',
      'stop\nspam',
      'eval "window"',
      'constructor',
    ])
      expect(parseRule('all\nsource hosted\nthen\n' + action).ok).toBe(false)
    for (const condition of [
      'text "https://example.com/hook"',
      'sender "secret=private"',
      'text "unclosed',
      'not kind update',
      'source peer unknown',
      'kind',
      'x hello',
      'peer Chris',
      'peer ' + 'a'.repeat(63),
      'peer ' + 'X'.repeat(64),
      'text ' + Array(13).fill('hi').join(' '),
      'text "hi"x',
      '__proto__ here',
    ]) {
      const parsed = parseRule('all\n' + condition + '\nthen\nstar')
      expect(!parsed.ok && parsed.line).toBe(2)
    }
    expect(parseRule('any\nthen\nstar').ok).toBe(false)
    expect(parseRule(' '.repeat(LIMITS.script + 1)).ok).toBe(false)
  })

  test('spoilers, peer keys and hidden content cannot drive a rule or a search', () => {
    const e = entry(1, 'hi ||deploy||', {
      adapter: 'p2p:mine',
      actor: user('deploy', { display_name: 'Lee' }),
      media: 'deploy.pdf',
      mediaSpoiler: true,
    })
    expect(factsOf(e).username).toBe('')
    const mail = classify([e], { ...defaults(), rules: [rule()] }, visible)
    expect(mail[0].effects).toEqual([])
    expect(select(mail, 'all', { ...clearFilter(), search: 'deploy' }, 'recent')).toEqual([])
    const hidden = classify([entry(1)], { ...defaults(), rules: [rule()] }, () => false)
    expect(hidden[0].facts).toBeNull()
    expect(hidden[0].star).toBe(false)
  })
})

describe('Local mailboxes', () => {
  test('stop blocks later effects, a manual exception survives resorting and can be reset', () => {
    const p = { ...defaults(), rules: [rule(), rule('all\nkind mention\nthen\nspam', 'r2')] }
    const e = entry(1)
    expect(foldersOf(p)).toEqual(['folder:Releases'])
    const [letter] = classify([e], p, visible)
    expect(letter.folder).toBe('folder:Releases')
    expect(letter.star).toBe(true)
    expect(letter.effects.map(t => t.action.value)).toEqual(['Check release'])
    const moved = withMark(p, e.key, { folder: 'archive', star: false })
    expect(classify([e], moved, visible)[0].folder).toBe('archive')
    expect(withMark(moved, e.key, { folder: null, star: null })).toEqual(p)
  })

  test('trash is local, reversible, isolated from starred and all, and suppresses jobs', () => {
    const first = entry(1)
    const secondary = entry(2)
    const prefs = withMark({ ...defaults(), rules: [rule()] }, secondary.key, {
      folder: 'folder:Trash',
    })
    const marked = withMark(prefs, first.key, { folder: 'trash', star: true })
    const mail = classify([first, secondary], marked, visible)
    const filter = clearFilter()
    expect(select(mail, 'trash', filter, 'recent')).toMatchObject([
      { star: true, entry: { unread: true }, effects: [] },
    ])
    expect(select(mail, 'all', filter, 'recent').map(l => l.entry.id)).toEqual([2])
    expect(select(mail, 'starred', filter, 'recent').map(l => l.entry.id)).toEqual([2])
    const back = withMark(marked, first.key, { folder: 'inbox' })
    expect(classify([first], back, visible)[0]).toMatchObject({
      star: true,
      folder: 'inbox',
      entry: { unread: true },
    })
    expect(inboxPreferences.decode(inboxPreferences.encode(marked))).toEqual(marked)
  })

  test('bulk filing is a single immutable update, preserving stars and deduplicating rows', () => {
    const original = withMark(defaults(), 'a', { star: true })
    const moved = withMark(original, ['a', 'b', 'a'], { folder: 'folder:Work' })
    expect(moved.marks).toEqual([
      { key: 'a', star: true, folder: 'folder:Work' },
      { key: 'b', star: null, folder: 'folder:Work' },
    ])
    expect(withMark(moved, ['a', 'b'], { folder: null })).toEqual(original)
    expect(original.marks[0].folder).toBeNull()
    const many = Array.from({ length: LIMITS.selection + 1 }, (_, i) => String(i))
    expect(() => withMark(original, many, { folder: 'spam' })).toThrow()
  })

  test('repeat quarantine is local to a conversation and suppresses side effects', () => {
    const p = { ...defaults(), rules: [rule()], antispam: true }
    const mail = classify(
      [
        entry(3),
        entry(1),
        entry(2),
        entry(4, undefined, { conversation: 'c2' }),
        entry(70),
        entry(80, 'https://site.example/deploy '.repeat(5)),
      ],
      p,
      visible
    )
    const spam = select(mail, 'spam', clearFilter(), 'oldest')
    expect(spam.map(l => l.entry.id)).toEqual([3, 80])
    expect(spam.every(l => !l.effects.length && l.entry.unread)).toBe(true)
    expect(select(mail, 'all', clearFilter(), 'recent')).toHaveLength(6)
    expect(select(mail, 'starred', clearFilter(), 'recent')).toHaveLength(4)
  })

  test('spam suppresses external effects even after filing and deliberate recovery', () => {
    const e = entry(1)
    const p = {
      ...defaults(),
      rules: [
        rule('all\nkind mention\nthen\nspam'),
        rule('all\nkind mention\nthen\narchive\nsend "Hello"', 'archive'),
      ],
    }
    const letters = classify([e], p, visible)
    expect(letters[0].folder).toBe('spam')
    expect(letters[0].effects).toEqual([])
    const filter = { ...clearFilter(), search: 'release' }
    expect(select(letters, 'all', filter, 'recent')).toEqual([])
    expect(select(letters, 'spam', filter, 'recent')).toEqual(letters)
    const restored = classify([e], withMark(p, e.key, { folder: 'inbox' }), visible)
    expect(restored[0].folder).toBe('inbox')
    expect(restored[0].effects).toEqual([])
  })

  test('filters compose across devices without confusing sites with identical names', () => {
    const peer = entry(3, undefined, { adapter: 'p2p:mine' })
    const p = withMark(defaults(), entry(1).key, { star: true })
    const letters = classify([entry(1), peer, entry(2)], p, visible)
    const selected = select(
      letters,
      'inbox',
      { ...clearFilter(), kind: 'mentions', search: 'léon Team', place: placeKey(entry(1)) },
      'priority'
    )
    expect(selected.map(l => l.entry.id)).toEqual([1, 2])
    expect(select(letters, 'all', { ...clearFilter(), source: 'peer' }, 'recent')[0].entry).toBe(
      peer
    )
  })

  test('settings reject damaged rules, duplicate IDs, oversized and future records', () => {
    const p = { ...defaults(), rules: [rule()] }
    const storage = { scoped: (key: string) => key }
    expect(inboxPreferences.key(storage, 'https://one', 'x')).not.toBe(
      inboxPreferences.key(storage, 'https://two', 'x')
    )
    const raw = inboxPreferences.encode({ ...p, grants: ['secret'] } as typeof p)
    expect(raw).not.toContain('secret')
    expect(inboxPreferences.decode(raw)).toEqual(p)
    for (const data of [
      '{',
      'x'.repeat(LIMITS.settings + 1),
      JSON.stringify({ ...p, v: 2 }),
      JSON.stringify({ ...p, v: 1, rules: [rule(), rule()] }),
      JSON.stringify({ ...p, v: 1, rules: [rule('invalid'), rule(exampleRule, 'r2')] }),
    ])
      expect(inboxPreferences.decode(data)).toEqual(defaults())
  })
})
