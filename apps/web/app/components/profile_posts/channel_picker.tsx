'use client'

import { useState, type ReactNode } from 'react'
import { channelChoices, setChannelChoice } from '../../lib/channel_feed/choices'
import { MAX_CHANNELS, type Source } from '../../lib/channel_feed/history'
import { canReadChannels, eligibleChannel, loadChannels } from '../../lib/channel_feed/sources'
import { AccountProvider, useAccount, useStore } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import { serverName } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import type { Channel } from '../../lib/types'
import { Button, CheckRow, Select, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useAccountWork, useAction } from '../loaded'
import { useNameLabels } from '../name'
import { Dialog, FieldError } from '../ui'

function description(channel: Channel) {
  const follows = channel.follows
  if (channel.announcement) return 'Announcements'
  if (follows && (follows.live || follows.paused)) return 'Receives mirrored announcements'
  return null
}

function ServerChannels({
  server,
  list,
}: {
  server: string
  list: (sources: readonly Source[]) => ReactNode
}) {
  const epoch = useStore(s => s.channelLabelEpoch)
  const [load] = useAccountWork(
    (account, signal) => loadChannels(account, server, signal),
    [server, epoch]
  )
  return (
    <Loaded load={load} what="these channels" empty="No channels available in this server.">
      {channels => list(channels.map(c => ({ server, channel: c.id })))}
    </Loaded>
  )
}

function Picker({ close }: { close: () => void }) {
  const account = useAccount()
  const state = useStore(s => s)
  account.viewing.useViewing(s => s.revision)
  const say = useNameLabels()
  const choices = channelChoices(account)
  const selected = useLive(choices)
  const [picked, pick] = useState<string | null>(null)
  const [query, search] = useState('')
  const [error, fail] = useState<string | null>(null)
  const page = useAction()
  if (!state.me || !canReadChannels(account)) return null
  const servers = state.me.servers
  const server =
    picked === '' && selected.length
      ? ''
      : (servers.find(s => s.name === picked)?.name ?? servers[0]?.name ?? '')
  const full = selected.length >= MAX_CHANNELS
  const needle = query.trim().replace(/^#/, '').toLowerCase()
  const toggle = (source: Source, enabled: boolean) => {
    if (channelChoices(account) !== choices) return
    fail(setChannelChoice(account, source, enabled))
  }
  const more = () =>
    page.run(
      async () => {
        if (channelChoices(account) !== choices) return
        await state.loadMoreServers()
        const latest = account.store.getState()
        if (
          channelChoices(account) === choices &&
          latest.serversMore &&
          latest.me?.servers.length === servers.length
        )
          page.fail('Could not load more servers. Try again.')
      },
      { text: () => 'Could not load more servers. Try again.' }
    )
  const list = (sources: readonly Source[]) => {
    const rows = sources
      .map((source, index) => {
        const channel = eligibleChannel(account, source)
        // A saved channel can become inaccessible. Keep a way to remove
        // its reference without showing the old channel or server name.
        if (!channel && server) return null
        const label = channel
          ? '#' + say.covered(channel.name, 'Channel')
          : 'Unavailable channel ' + (index + 1)
        if (!label.toLowerCase().includes(needle)) return null
        const checked = selected.some(
          c => c.server === source.server && c.channel === source.channel
        )
        const group = server ? null : servers.find(s => s.name === source.server)
        const line = !channel ? (
          <>{group && <>{say(serverName(group))} · </>}Uncheck to remove from Feed.</>
        ) : group ? (
          say(serverName(group))
        ) : (
          description(channel)
        )
        return (
          <CheckRow
            key={JSON.stringify([source.server, source.channel])}
            checked={checked}
            disabled={full && !checked}
            label={label}
            line={line}
            onChange={on => toggle(source, on)}
          />
        )
      })
      .filter(Boolean)
    if (!rows.length)
      return (
        <p role="status" className="text-sm text-on-surface-variant">
          {needle ? 'No matching channels.' : 'No channels available in this server.'}
        </p>
      )
    return <div className="max-h-dvh-50 overflow-y-auto overscroll-contain">{rows}</div>
  }
  return (
    <Dialog title="Choose channels" onClose={close} full top>
      <Stack gap="sm">
        <Row gap="sm" justify="between" wrap>
          <span role="status" className="text-sm text-on-surface-variant">
            {selected.length} of {MAX_CHANNELS} selected
          </span>
          <Button variant="filled" onClick={close}>
            Done
          </Button>
        </Row>
        {(servers.length > 0 || selected.length > 0) && (
          <Select
            label="Server"
            place="min-w-0 w-full"
            value={server}
            onChange={e => {
              pick(e.currentTarget.value)
              search('')
              fail(null)
            }}
          >
            {selected.length > 0 && <option value="">Selected channels ({selected.length})</option>}
            {servers.map(item => (
              <option value={item.name} key={item.name}>
                {say(serverName(item))}
              </option>
            ))}
          </Select>
        )}
        {state.serversMore && (
          <Button busy={page.busy ? 'keep-focus' : false} onClick={() => void more()}>
            Load more servers
          </Button>
        )}
        <FieldError message={page.error} />
        {server || selected.length ? (
          <>
            <TextField
              label="Search channels"
              value={query}
              autoComplete="off"
              maxLength={128}
              onChange={e => search(e.currentTarget.value)}
            />
            {full && (
              <p className="text-sm text-on-surface-variant">
                Remove a selected channel to add another.
              </p>
            )}
            <FieldError message={error} />
            {server ? <ServerChannels server={server} list={list} /> : list(selected)}
          </>
        ) : (
          <p className="text-sm">Join a server to add channels to your feed.</p>
        )}
      </Stack>
    </Dialog>
  )
}

export function ChannelPicker({ account, close }: { account: AccountSession; close: () => void }) {
  return (
    <AccountProvider session={account}>
      <Picker key={account.renderKey} close={close} />
    </AccountProvider>
  )
}
