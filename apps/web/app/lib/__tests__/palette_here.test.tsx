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

test('a message field describes its shortcut, hint, Unicode count and validation error', () => {
  const html = markup({
    field: {
      kind: 'message',
      label: 'Message',
      hint: 'Reply in this thread',
      initial: 'A😀B',
      max: 2,
    },
    inspect: () => ({ problem: 'Too long.' }),
  })
  const input = html.match(/<textarea[^>]*>/)?.[0] ?? ''
  const described = input.match(/aria-describedby="([^"]+)"/)?.[1]?.split(' ') ?? []
  expect(described).toHaveLength(4)
  for (const id of described) expect(html).toContain(`id="${id}"`)
  expect(html).toContain('aria-labelledby=')
  expect(input).toContain('aria-invalid="true"')
  expect(html).toContain('Shift+Enter for a new line')
  expect(html).toContain('3 / 2')
  expect(html).toContain('role="alert"')
  expect(html).toContain('Too long.')
})

test('a request requiring confirmation is blocked until the invite warning is acknowledged', () => {
  const html = markup({
    field: { kind: 'message', label: 'Message', initial: 'invite' },
    inspect: () => ({ problem: null, confirm: 'This code lets people join.' }),
  })
  expect(html).toContain('This code lets people join.')
  expect(html).toContain('aria-checked="false"')
  expect(html.match(/<button type="submit"[^>]+>/)?.[0]).toContain(' disabled=""')
})

test('an unavailable command has a way back even when there is no specific reason', () => {
  const html = markup({ inspect: () => ({ problem: null, unavailable: true }) })
  expect(html).toContain('aria-label="Back"')
  expect(html).toContain('This command is no longer available here.')
  expect(html).not.toContain('data-place-link')
  expect(html).not.toContain('<textarea')
})
