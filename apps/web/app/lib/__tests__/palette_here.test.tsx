import { expect, test } from 'bun:test'
import { Send } from 'lucide-react'
import { renderToStaticMarkup } from 'react-dom/server'
import { PaletteHere } from '../../components/palette_here'
import { AccountProvider } from '../client/react'
import type { HereRequest } from '../here_request'
import { testAccount } from './test_account'

function markup(changes: Partial<HereRequest>) {
  const account = testAccount('reader')
  const request: HereRequest = {
    id: 'here_send',
    key: 'garden/c4/send',
    title: 'Send a message here',
    place: { kind: 'channel', server: 'garden', channelId: 4 },
    icon: Send,
    field: { label: 'Message', kind: 'message', max: 4 },
    submitLabel: 'Send',
    inspect: value => ({ problem: value.trim() ? null : 'Enter a message.' }),
    run: async () => ({ message: 'Sent in' }),
    ...changes,
  }
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <PaletteHere request={request} />
    </AccountProvider>
  )
}

test('a text request counts Unicode characters and uses the destination pill', () => {
  const html = markup({ field: { label: 'Message', kind: 'message', max: 3, initial: 'A😀B' } })
  expect(html).toContain('3 / 3')
  expect(html).toContain('data-place-link="pending"')
  expect(html).toContain('>Message</label>')
  expect(html).not.toContain('type="file"')
  expect(html.match(/<button type="submit"[^>]+>/)?.[0]).not.toContain(' disabled=""')
})

test('an empty message and a message over the limit cannot be submitted', () => {
  for (const initial of ['', '😀😀😀😀😀']) {
    const html = markup({ field: { label: 'Message', kind: 'message', max: 4, initial } })
    expect(html.match(/<button type="submit"[^>]+>/)?.[0]).toContain(' disabled=""')
  }
})

test('losing access hides a previously filled field and its destination', () => {
  const html = markup({
    field: { label: 'Message', kind: 'message', initial: 'Previously visible text' },
    inspect: () => ({ problem: "You can't send messages here", unavailable: true }),
  })
  expect(html).toContain('You can&#x27;t send messages here')
  expect(html).not.toContain('Previously visible text')
  expect(html).not.toContain('data-place-link')
  expect(html.match(/<button type="submit"[^>]+>/)?.[0]).toContain(' disabled=""')
})
