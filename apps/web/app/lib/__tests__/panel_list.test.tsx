import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AlarmClock } from 'lucide-react'
import { Inset } from '../../components/layout'
import { EmptyState, PanelRows } from '../../components/layout/panel_list'

test('an empty panel owns one inset and announces its message separately from actions', () => {
  const html = renderToStaticMarkup(
    <EmptyState icon={AlarmClock} title="Reminders" actions={<button>Clear filters</button>}>
      No matches.
    </EmptyState>
  )
  expect(html.match(/\bp-\(--space-lg\)/g)).toHaveLength(1)
  expect(html).toContain('wrap-anywhere')
  expect(html).toContain('aria-hidden="true"')
  expect(html).toMatch(/role="status".*Reminders.*No matches\.<\/p><\/div><button>Clear filters/)
})

test('a card or dialog supplies the only inset for contained content', () => {
  const html = renderToStaticMarkup(
    <Inset pad="lg" gap="sm">
      <EmptyState contained>No reminders.</EmptyState>
      <PanelRows contained label="Other items">
        <li>Item</li>
      </PanelRows>
    </Inset>
  )
  expect(html.match(/\bp-\(--space-[^)]+\)/g)).toEqual(['p-(--space-lg)'])
  expect(html).toContain('<ul aria-label="Other items"')
})

test('a populated panel uses its own compact gutter and labelled list', () => {
  const html = renderToStaticMarkup(
    <PanelRows divided label="Notifications">
      <li>One</li>
      <li>Two</li>
    </PanelRows>
  )
  expect(html).toContain('p-(--space-xs)')
  expect(html).toContain('<ul aria-label="Notifications"')
  expect(html).toContain('divide-y')
  expect(html).not.toContain('data-empty-state')
})
