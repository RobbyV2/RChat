import { describe, expect, test } from 'bun:test'
import {
  ABOUT_MAX,
  NO_ABOUT,
  aboutChange,
  aboutError,
  aboutText,
  hostedAbout,
  hostedAboutPatch,
  iconKind,
  cardRef,
  cardWrite,
  p2pAbout,
  p2pAboutContent,
  withoutCardEvent,
} from '../server_about'
import { type Block, initialPreview, publicLayout } from '../server_browser/preview'
import { iconLook } from '../server_icon'
import { contrast } from '../server_colors'

describe('server about', () => {
  test('a description is cleaned like a bio and cut at the limit', () => {
    expect(aboutText('  Hello\u0007\n\n\n\nworld  ')).toBe('Hello\n\nworld')
    expect(aboutText('   ')).toBeNull()
    expect(aboutText(42)).toBeNull()
    const long = '\u{1F600}'.repeat(ABOUT_MAX + 5)
    expect(Array.from(aboutText(long)!).length).toBe(ABOUT_MAX)
    expect(aboutError('x'.repeat(ABOUT_MAX))).toBeNull()
    expect(aboutError('x'.repeat(ABOUT_MAX + 1))).toBe('Description must be at most 300 characters')
  })

  test('only the two icon kinds are read, anything else is the letter', () => {
    expect(iconKind('identicon')).toBe('identicon')
    expect(iconKind('letter')).toBe('letter')
    expect(iconKind('Identicon')).toBe('letter')
    expect(iconKind(undefined)).toBe('letter')
  })

  test('hosted and P2P servers read to the same about', () => {
    expect(hostedAbout({ description: 'Hi', icon_kind: 'identicon' })).toEqual({
      text: 'Hi',
      icon: 'identicon',
    })
    expect(hostedAbout({})).toEqual(NO_ABOUT)
    expect(p2pAbout({ text: 'Hi', icon: 'identicon', extra: 1 })).toEqual({
      text: 'Hi',
      icon: 'identicon',
    })
    expect(p2pAbout(null)).toEqual(NO_ABOUT)
    expect(p2pAbout(['text'])).toEqual(NO_ABOUT)
    expect(p2pAbout({ text: 7, icon: 'square' })).toEqual(NO_ABOUT)
  })

  test('a save changes only what differs, and blank clears the description', () => {
    const saved = { text: 'Hi', icon: 'letter' as const }
    expect(aboutChange(saved, ' Hi ', 'letter')).toBeNull()
    expect(aboutChange(saved, 'Hey', 'letter')).toEqual({ text: 'Hey' })
    expect(aboutChange(saved, '  ', 'identicon')).toEqual({ text: null, icon: 'identicon' })
    expect(hostedAboutPatch({ text: null, icon: 'identicon' })).toEqual({
      description: null,
      icon_kind: 'identicon',
    })
    expect(hostedAboutPatch({ icon: 'letter' })).toEqual({ icon_kind: 'letter' })
  })

  test('a P2P write keeps the fields it does not know', () => {
    const current = { text: 'Old', icon: 'letter', banner: 'kept' }
    expect(p2pAboutContent(current, { icon: 'identicon' })).toEqual({
      text: 'Old',
      icon: 'identicon',
      banner: 'kept',
    })
    expect(p2pAboutContent(current, { text: null })).toEqual({ icon: 'letter', banner: 'kept' })
    expect(p2pAboutContent(null, { text: ' New\n\n\n\nline ' })).toEqual({ text: 'New\n\nline' })
    const long = 'y'.repeat(ABOUT_MAX + 9)
    expect((p2pAboutContent(null, { text: long }).text as string).length).toBe(ABOUT_MAX)
  })

  test('an icon on a server color gets readable ink, without one it keeps the theme', () => {
    expect(iconLook('letter', 'club', null)).toEqual({ bg: null, fg: null })
    expect(iconLook('letter', 'club', 'nope')).toEqual({ bg: null, fg: null })
    for (const bg of ['#000000', '#FFFFFF', '#6750a4', '#ffd700']) {
      for (const kind of ['letter', 'identicon'] as const) {
        const look = iconLook(kind, 'club', bg)
        expect(look.bg).toBe(bg.toLowerCase())
        expect(contrast(look.bg!, look.fg!)).toBeGreaterThanOrEqual(3)
      }
    }
  })
})

describe('room card settings', () => {
  const note = { kind: 'note', audience: 'members', text: 'Members meet at 9' } as const
  const tag = { kind: 'topics', audience: 'invite', tags: ['Jazz'] } satisfies Block
  const preview = {
    before: initialPreview,
    layout: { v: 1 as const, blocks: [note, tag] },
  }

  const invite = publicLayout
  const saved = (current: Record<string, unknown> | null, card: unknown, edit = preview) => {
    const write = cardWrite(p2pAbout(current, card), edit, invite)
    const register = p2pAboutContent(
      current,
      {},
      {
        preview: write.preview,
        members: write.members && 'event-1',
      }
    )
    return { register, members: write.members }
  }

  test('the register holds what an invite shows and names the event with the whole card', () => {
    const { register, members } = saved({ keep: true }, null)
    expect(register).toEqual({
      keep: true,
      preview: { revision: 1, layout: { v: 1, blocks: [tag] }, members: 'event-1' },
    })
    expect(JSON.stringify(register)).not.toContain('Members meet')
    expect(members).toEqual({ v: 1, layout: preview.layout })
    expect(cardRef(register)).toBe('event-1')
    expect(p2pAbout(register, members).preview).toEqual({ revision: 1, layout: preview.layout })
    expect(p2pAbout(register, members).partial).toBeUndefined()
    expect(p2pAbout(register)).toMatchObject({
      preview: { revision: 1, layout: { v: 1, blocks: [tag] } },
      partial: true,
    })
    expect(withoutCardEvent(register)).toEqual({
      keep: true,
      preview: { revision: 1, layout: { v: 1, blocks: [tag] } },
    })
  })

  test('a card with only invite sections needs no event', () => {
    const open = { before: initialPreview, layout: { v: 1 as const, blocks: [tag] } }
    const { register, members } = saved(null, null, open)
    expect(members).toBeNull()
    expect(register).toEqual({ preview: { revision: 1, layout: open.layout } })
    expect(p2pAbout(register)).toMatchObject({ preview: { revision: 1, layout: open.layout } })
    expect(p2pAbout(register).partial).toBeUndefined()
  })

  test('an event that does not extend the register, and member sections in a register, do not show', () => {
    const { register } = saved(null, null)
    const other = { v: 1, layout: { v: 1, blocks: [note] } }
    expect(p2pAbout(register, other)).toMatchObject({
      preview: { layout: { blocks: [tag] } },
      partial: true,
    })
    const leaked = { preview: { revision: 3, layout: preview.layout } }
    expect(p2pAbout(leaked).preview).toEqual({ revision: 3, layout: { v: 1, blocks: [tag] } })
  })

  test('a stale revision, and a card not held whole, cannot be saved over', () => {
    const { register, members } = saved(null, null)
    expect(() => saved(register, members)).toThrow()
    expect(() =>
      saved(register, null, {
        before: p2pAbout(register).preview!,
        layout: preview.layout,
      })
    ).toThrow()
    const next = saved(register, members, {
      before: p2pAbout(register, members).preview!,
      layout: { v: 1, blocks: [tag] },
    })
    expect(next.register).toEqual({ preview: { revision: 2, layout: { v: 1, blocks: [tag] } } })
    expect(p2pAboutContent(register, { text: 'Hello' })).toEqual({ ...register, text: 'Hello' })
    expect(hostedAboutPatch({ preview })).toEqual({
      preview: { layout: preview.layout, revision: 0 },
    })
  })

  test('newer settings survive icon edits and reject unsupported preview edits', () => {
    const future = { preview: { layout: preview.layout, revision: 1, newSetting: true } }
    expect(p2pAbout(future).preview).toBeNull()
    expect(p2pAboutContent(future, { icon: 'letter' }).preview).toEqual(future.preview)
    expect(() =>
      cardWrite(p2pAbout(future), { ...preview, before: future.preview }, publicLayout)
    ).toThrow()
  })
})
