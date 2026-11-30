import { afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelEnd, ChannelRowEnd, RowTyping } from '../../components/typing_indicator'
import type { ChannelTyping } from '../display'
import { shownUser } from '../people'
import { user } from './fixtures'
import { useStore } from '../store'

// Markup renders with the store's initial state.
const initial = useStore.getInitialState()
const before = { anim: initial.anim, streamer: initial.streamer }
afterEach(() => {
  initial.anim = before.anim
  initial.streamer = before.streamer
})

describe('typing dots on rows', () => {
  test('are three dots in the typing slot, which the style sheet bounces only while it plays', () => {
    const still = renderToStaticMarkup(<RowTyping names={['Alice']} />)
    expect(still).toContain('aria-label="Alice is typing"')
    expect(still).toContain('title="Alice is typing"')
    expect(still).toContain('data-motion="typing.channel"')
    expect(still.split('size-1 rounded-full bg-current')).toHaveLength(4)
    expect(still).not.toContain('animate-')
    initial.anim = { on: true, motion: 'always', style: 'subtle', custom: {} }
    expect(renderToStaticMarkup(<RowTyping names={['Alice']} />)).toBe(still)
  })

  test('hide names in streamer mode', () => {
    initial.streamer = true
    const html = renderToStaticMarkup(<RowTyping names={['Alice', 'Bob']} />)
    expect(html).toContain('aria-label="2 people are typing"')
    expect(html).not.toContain('Alice')
  })

  test('channel rows show the selected typing style and keep their unread or ping indicators', () => {
    const person = shownUser(user('ann'), {
      name: 'Robin',
      avatar_kind: 'color',
      avatar_color: '#446688',
      avatar_image: null,
    })
    const row = (mode: ChannelTyping, showPicture: boolean, pings = 0) =>
      renderToStaticMarkup(
        <ChannelRowEnd
          mode={mode}
          peer={false}
          typers={[{ who: 'ann', name: 'Robin', person: showPicture ? person : null }]}
          pings={pings}
          unread
        />
      )
    const picture = row('avatars', true, 3)
    expect(picture).toContain('aria-label="Robin is typing"')
    expect(picture).toContain('#446688')
    expect(picture).toContain('data-ping-badge="3"')
    expect(picture).not.toContain('data-typing-dots')
    expect(row('dots', true)).toContain('data-typing-dots')
    expect(row('avatars', false)).toContain('data-typing-dots')
    expect(row('avatars', false)).not.toContain('#446688')
    expect(row('off', true)).toContain('title="Unread"')
    expect(row('off', true, 3)).toContain('data-ping-badge="3"')
    expect(row('off', true)).not.toContain('is typing')
    initial.streamer = true
    expect(row('avatars', true)).toContain('aria-label="Someone is typing"')
    expect(row('avatars', true)).not.toContain('Robin')
  })

  test('take the unread dot place, and come before a ping count', () => {
    const end = (typers: string[], pings: number, unread: boolean) =>
      renderToStaticMarkup(<ChannelEnd typers={typers} pings={pings} unread={unread} />)
    expect(end([], 0, false)).toBe('')
    expect(end([], 0, true)).toContain('title="Unread"')
    expect(end([], 2, true)).toContain('data-ping-badge="2"')
    const typing = end(['Bob'], 0, true)
    expect(typing).toContain('data-typing-dots')
    expect(typing).not.toContain('title="Unread"')
    const both = end(['Bob'], 3, true)
    expect(both.indexOf('data-typing-dots')).toBeLessThan(both.indexOf('data-ping-badge="3"'))
  })
})
