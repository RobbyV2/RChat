import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChatEmpty } from '../../components/message_list'
import { MessagePane } from '../../components/message_pane'
import { AccountProvider } from '../client/react'
import { onboardingOf } from '../place/onboarding'
import { HostedServer } from '../place/place'
import { ChannelPermBit } from '../types'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { testAccount } from './test_account'

test('an empty conversation shows its title over its line', () => {
  const html = renderToStaticMarkup(<ChatEmpty title="No messages here yet" line="Say hi." />)
  expect(html.indexOf('No messages here yet')).toBeGreaterThan(-1)
  expect(html.indexOf('Say hi.')).toBeGreaterThan(html.indexOf('No messages here yet'))
  expect(html).toContain('text-2xl')
})

test('an empty channel offers one way to join and prompts only members who can post', () => {
  const account = testAccount('reader')
  const { store } = account
  const guide = onboardingOf(HostedServer.open(account, 'club')).guide
  const render = (state: 'pending' | 'held' | 'in', send = false) => {
    const perms = ChannelPermBit.ViewChannels | (send ? ChannelPermBit.SendMessages : 0n)
    const club = serverDetail('club', { channels: [{ ...textChannel(1), my_perms: perms }] })
    store.setState({
      me: me('reader', { servers: [summary('club')] }),
      view: { kind: 'channel', server: 'club', channelId: 1 },
      servers: { club },
      messages: { c1: [] },
    })
    Object.assign(store.getInitialState(), store.getState())
    guide.data.initial = () => ({
      me: { state, rulesDue: null, rulesVersion: null, missing: [], answers: {} },
      config: {},
      progress: { mode: 'all', picked: [], todos: [], welcomeDue: false },
    })
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <MessagePane onMenu={() => {}} onMembers={() => {}} />
      </AccountProvider>
    )
  }
  for (const state of ['pending', 'held'] as const) {
    const html = render(state)
    expect(html).toContain('No messages here yet')
    expect(html).toContain('data-join-banner')
    expect(html.includes('Finish joining')).toBe(state === 'pending')
    expect(html).not.toContain('data-no-send')
    expect(html).not.toContain('Be the first')
  }
  const readOnly = render('in')
  expect(readOnly).not.toContain('data-join-banner')
  expect(readOnly).toContain('data-no-send')
  expect(readOnly).not.toContain('Be the first')
  const open = render('in', true)
  expect(open).toContain('Be the first')
  expect(open).toContain('<textarea')
})

test('the ends of a list are its first and last keys', async () => {
  const { listEnds } = await import('../../components/message_list')
  expect(listEnds([])).toBeNull()
  expect(listEnds([{ id: 'a' }, { id: 'b' }, { id: 'c' }])).toEqual({ first: 'a', last: 'c' })
})
