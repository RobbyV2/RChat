import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterView } from '../../components/letters/letter_view'
import { LetterMailbox } from '../letters/mailbox'

function fixture() {
  const box = new LetterMailbox()
  const first = box.send('ana', {
    to: ['ben', 'cam'],
    cc: [],
    bcc: [],
    subject: 'Plans',
    body: 'First message',
  })
  const reply = (author: string, body: string) =>
    box.reply(author, first.message.id, 'all', { body })
  const render = () =>
    renderToStaticMarkup(
      <LetterView conversation={box.view('ana', first.cid)!} onReply={() => {}} />
    )
  return { reply, render }
}

test('a linear letter keeps simple reply controls and needs no branch selector', () => {
  const { reply, render } = fixture()
  reply('ben', 'See you there')
  const html = render()
  expect(html).not.toContain('By branch')
  expect(html).not.toContain('In reply to')
  expect(html).toContain('Reply all')
  expect(html.match(/<article/g)).toHaveLength(2)
})

test('the timeline shows every visible branch in order with a single shared parent', () => {
  const { reply, render } = fixture()
  reply('ben', 'First fork')
  reply('cam', 'Second fork')
  const html = render()
  expect(html).toContain('Timeline')
  expect(html).toContain('By branch')
  expect(html).toContain('2 branches')
  expect(html).toContain('Branch 1')
  expect(html).toContain('Branch 2')
  expect(html.match(/<article/g)).toHaveLength(3)
  expect(html.match(/In reply to/g)).toHaveLength(1)
  expect(html.indexOf('First message')).toBeLessThan(html.indexOf('First fork'))
  expect(html.indexOf('First fork')).toBeLessThan(html.indexOf('Second fork'))
})
