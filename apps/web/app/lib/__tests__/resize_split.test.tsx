import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ResizeSplit } from '../../components/layout/resize_split'

test('a resize handle is a labelled separator with its size and bounds, hidden on phones', () => {
  const html = renderToStaticMarkup(
    <ResizeSplit
      label="Resize member list"
      edge="start"
      size={999}
      bounds={{ min: 200, max: 420, initial: 240 }}
      onSize={() => {}}
    />
  )
  expect(html).toContain('role="separator"')
  expect(html).toContain('aria-label="Resize member list"')
  expect(html).toContain('title="Resize member list"')
  expect(html).toContain('aria-orientation="vertical"')
  expect(html).toContain('aria-valuenow="420"')
  expect(html).toContain('aria-valuemin="200"')
  expect(html).toContain('aria-valuemax="420"')
  expect(html).toContain('tabindex="0"')
  expect(html).toContain('max-md:hidden')
  expect(html).toContain('order-first')
  expect(html).toContain('shrink-0')
  const row = renderToStaticMarkup(
    <ResizeSplit
      label="Resize call"
      axis="y"
      size={300}
      bounds={{ min: 160, max: 600, initial: 360 }}
      onSize={() => {}}
    />
  )
  expect(row).toContain('aria-orientation="horizontal"')
  expect(row).toContain('cursor-row-resize')
  expect(row).toContain('-bottom-1')
})
