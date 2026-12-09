import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChatEmpty } from '../../components/message_list'

test('an empty conversation shows its title over its line', () => {
  const html = renderToStaticMarkup(<ChatEmpty title="No messages here yet" line="Say hi." />)
  expect(html.indexOf('No messages here yet')).toBeGreaterThan(-1)
  expect(html.indexOf('Say hi.')).toBeGreaterThan(html.indexOf('No messages here yet'))
  expect(html).toContain('text-2xl')
})

test('the ends of a list are its first and last keys', async () => {
  const { listEnds } = await import('../../components/message_list')
  expect(listEnds([])).toBeNull()
  expect(listEnds([{ id: 'a' }, { id: 'b' }, { id: 'c' }])).toEqual({ first: 'a', last: 'c' })
})
