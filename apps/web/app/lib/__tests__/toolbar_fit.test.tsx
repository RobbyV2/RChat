import { describe, expect, test } from 'bun:test'
import { notAName } from '../names'
import { renderToStaticMarkup } from 'react-dom/server'
import { Forward, MessageSquareText, Pencil, Reply, Trash2 } from 'lucide-react'
import { MessageToolbar, type ToolbarAction } from '../../components/message_toolbar'
import { msg } from './fixtures'

const action = (key: string, label: string, icon: ToolbarAction['icon']): ToolbarAction => ({
  key,
  label: notAName(label),
  icon,
  onClick: () => {},
})

describe('the toolbar buttons', () => {
  const html = renderToStaticMarkup(
    <MessageToolbar
      m={msg(1)}
      react
      actions={[
        action('edit', 'Edit', Pencil),
        action('reply', 'Reply', Reply),
        action('forward', 'Forward', Forward),
        action('thread', 'Reply in thread', MessageSquareText),
        action('delete', 'Delete message', Trash2),
      ]}
      onMore={() => {}}
    />
  )
  const buttons = [...html.matchAll(/<button ([^>]*)aria-label="([^"]*)"/g)]
  const labels = (attribute: string) =>
    buttons.filter(([, attrs]) => attrs.includes(attribute)).map(([, , label]) => label)

  test('the toolbar stays scrollable even with the extra Shift actions', () => {
    const bar = html.match(/<div role="toolbar"[^>]*class="([^"]*)"/)?.[1].split(' ') ?? []
    expect(bar).toContain('max-w-5/6')
    expect(bar).toContain('overflow-x-auto')
  })

  test('compact rows leave the quick reactions and their separator to More', () => {
    expect(labels('data-quick')).toEqual(
      labels('').filter(label => label.startsWith('React with '))
    )
    expect(labels('data-quick')).toHaveLength(3)
    expect(html).toMatch(/<span aria-hidden="true" data-quick=/)
  })

  test('tight rows keep Add reaction, Reply and More', () => {
    expect(labels('data-spare')).toEqual(['Edit', 'Forward', 'Reply in thread', 'Delete message'])
    expect(
      labels('').filter(
        label => !labels('data-quick').includes(label) && !labels('data-spare').includes(label)
      )
    ).toEqual(['Add reaction', 'Reply', 'More'])
  })
})
