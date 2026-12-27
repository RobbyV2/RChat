import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RemoteVoice } from '../../components/remote/voice'
import { AccountProvider } from '../client/react'
import { ChannelPermBit } from '../perm_bits'
import { serverAnswer, textChannel } from './fixtures'
import { testAccount } from './test_account'

const place = { host: 'holder.example', server: 'club' }

test('the voice panel requires a remote account, a voice channel, Connect and local viewing consent', () => {
  const account = testAccount('alice')
  const state = account.store.getInitialState()
  Object.assign(state, {
    instanceHost: 'member.example',
    settings: { ...state.settings, calls: true, fed: true, fed_servers_out: 'any' },
  })
  account.store.setState(state)
  const channel = {
    ...textChannel(1),
    kind: 'voice' as const,
    my_perms: ChannelPermBit.ViewChannels,
  }
  const detail = serverAnswer('club', { channels: [textChannel(2)] })
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RemoteVoice place={place} detail={detail} />
      </AccountProvider>
    )
  expect(render()).toBe('')
  detail.channels.push(channel)
  expect(render()).not.toContain('Join muted')
  channel.my_perms |= ChannelPermBit.Connect
  expect(render()).toContain('Join muted')
  channel.sensitive = true
  expect(render()).toContain('marked sensitive')
  expect(render()).not.toContain('Join muted')
  channel.sensitive = false
  state.guest = true
  expect(render()).not.toContain('Join muted')
})
