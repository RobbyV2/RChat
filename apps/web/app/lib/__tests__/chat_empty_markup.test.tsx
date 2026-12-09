import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChatEmpty } from '../../components/message_list'

test('an empty conversation shows its title over its line', () => {
  const html = renderToStaticMarkup(<ChatEmpty title="No messages here yet" line="Say hi." />)
  expect(html.indexOf('No messages here yet')).toBeGreaterThan(-1)
  expect(html.indexOf('Say hi.')).toBeGreaterThan(html.indexOf('No messages here yet'))
  expect(html).toContain('text-2xl')
})
