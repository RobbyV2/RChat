import { afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Pin, Trash2 } from 'lucide-react'
import { MessageToolbar } from '../../components/message_toolbar'
import { DISPLAY_DEFAULT, parseDisplay } from '../display'
import { useDisplay } from '../display_store'
import { doubleClickAct, doubleClickSkips, toolbarParts } from '../double_click'
import { useShiftHeld } from '../shift_key'
import { notAName } from '../names'
import { msg } from './fixtures'

const labels = (html: string) => [...html.matchAll(/aria-label="([^"]*)"/g)].map(x => x[1])
const bar = () =>
  labels(
    renderToStaticMarkup(
      <MessageToolbar
        m={msg(1)}
        react
        actions={[
          { key: 'delete', label: notAName('Delete message'), icon: Trash2, onClick: () => {} },
        ]}
        onMore={() => {}}
        extras={() => [{ label: 'Pin Message', icon: Pin, action: () => {} }]}
      />
    )
  )

afterEach(() => {
  useDisplay.setState({ display: DISPLAY_DEFAULT })
  useShiftHeld.setState({ held: false })
})

describe('the message toolbar choices', () => {
  test('by default: quick reactions, the actions and More', () => {
    const got = bar()
    expect(got.filter(l => l.startsWith('React with')).length).toBe(3)
    expect(got).toContain('Delete message')
    expect(got).not.toContain('Pin Message')
  })

  test('without quick reactions, only More, and Shift showing everything', () => {
    const at = (o: Partial<Parameters<typeof toolbarParts>[0]>) =>
      toolbarParts({ moreOnly: false, quickOn: true, shift: false, hasMore: true, ...o })
    expect(at({})).toEqual({ all: true, quick: true, extras: false })
    expect(at({ quickOn: false })).toEqual({ all: true, quick: false, extras: false })
    expect(at({ moreOnly: true })).toEqual({ all: false, quick: false, extras: false })
    expect(at({ moreOnly: true, hasMore: false })).toEqual({
      all: true,
      quick: true,
      extras: false,
    })
    expect(at({ moreOnly: true, quickOn: false, shift: true })).toEqual({
      all: true,
      quick: true,
      extras: true,
    })
  })

  test('the choices are kept per device and read defensively', () => {
    expect(parseDisplay(null)).toMatchObject({
      toolbarReactions: true,
      toolbarMoreOnly: false,
      doubleClick: true,
    })
    expect(
      parseDisplay(JSON.stringify({ v: 1, toolbarMoreOnly: 1, doubleClick: false }))
    ).toMatchObject({ toolbarMoreOnly: false, doubleClick: false })
  })
})

describe('a double-click on a message', () => {
  test('edits your own, answers others, or does nothing', () => {
    expect(doubleClickAct(true, true)).toBe('edit')
    expect(doubleClickAct(false, true)).toBe('reply')
    expect(doubleClickAct(false, false)).toBeNull()
  })
  test('is skipped over selected text and outside an element', () => {
    expect(doubleClickSkips(null, 'word')).toBe(true)
    expect(doubleClickSkips(null, '')).toBe(true)
  })
})
