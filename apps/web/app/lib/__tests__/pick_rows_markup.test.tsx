import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PickRows } from '../../components/member_search'
import { p2pName } from '../names'

const draw = (rows: string[], empty: string | null) =>
  renderToStaticMarkup(
    <PickRows
      rows={rows}
      keyOf={r => r}
      avatar={() => <i />}
      name={r => p2pName(r)}
      onPick={() => {}}
      empty={empty}
    />
  )

test('the rows name each member through the name component, or say that none match', () => {
  const html = draw(['Ann', 'Ben'], 'No matching members.')
  expect(html).toContain('aria-label="Members"')
  expect(html.match(/<button/g)).toHaveLength(2)
  expect(html).toContain('streamer')
  expect(html.includes('No matching members.')).toBe(false)
  expect(draw([], 'No matching members.')).toContain('No matching members.')
  expect(draw([], null).includes('<p')).toBe(false)
})
