'use client'

import { useEffect, useState } from 'react'
import { ArrowLeft, Globe, Search } from 'lucide-react'
import type { Channel, Message, SearchResult } from '../../lib/api/gen'
import { useAccount, useStore } from '../../lib/client/react'
import { connections } from '../../lib/fed/connections'
import { directoryEnabled, directoryHost } from '../../lib/fed/lookup'
import type { RemoteInvite } from '../../lib/invite'
import { enterKey } from '../../lib/keys'
import { handleName, instanceAddress, serverCalled } from '../../lib/names'
import { matchContext, publicServers, remoteSearchPage } from '../../lib/remote/search'
import {
  homeHost,
  joinDisabled,
  placeKey,
  remoteUsername,
  supportsRemote,
  type Place,
} from '../../lib/remote/servers'
import { watchRemote } from '../../lib/remote/stream'
import { STAMP_MAX } from '../../lib/timestamps'
import { Button, ListRow, TextField } from '../controls'
import { Covered } from '../covered'
import { HostChip } from '../host_chip'
import { OpenRemote, RemoteInviteCard } from '../invite_card'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages } from '../loaded'
import { Name } from '../name'
import { ShortTime } from '../timestamp'
import { Masked, Note } from '../ui'
import { RemoteAttachment } from './files'

type Props = { place: Place; channel: Channel }
type Mode = 'messages' | 'directory'

// Mounted inside the chat's sensitive-channel gate. A switch of destination
// destroys the draft and the previous result set before another request.
export function RemoteSearch({ place, channel }: Props) {
  const username = useStore(s => (supportsRemote(s) && !joinDisabled(s) ? s.me?.username : null))
  if (!username || channel.kind !== 'text') return null
  return (
    <SearchTools
      key={JSON.stringify([username, placeKey(place), channel.id])}
      place={place}
      channel={channel}
    />
  )
}

function SearchTools({ place, channel }: Props) {
  const account = useAccount()
  const [mode, setMode] = useState<Mode | null>(null)
  const directory = useStore(directoryEnabled) && directoryHost(account, place.host) === place.host
  const off = channel.features?.some(f => f.key === 'message_search' && !f.on)
  const toggle = (target: Mode) => setMode(mode === target ? null : target)
  return (
    <Stack gap="xs">
      <Row gap="sm" wrap>
        <Button
          icon={Search}
          disabled={off}
          aria-expanded={mode === 'messages'}
          onClick={() => toggle('messages')}
        >
          Search channel
        </Button>
        {directory && (
          <Button
            icon={Globe}
            aria-expanded={mode === 'directory'}
            onClick={() => toggle('directory')}
          >
            Find public servers
          </Button>
        )}
      </Row>
      {off && <Note>Message search is off in this channel.</Note>}
      {mode && (mode === 'directory' ? directory : !off) && (
        <SearchForm key={mode} mode={mode} place={place} channel={channel} />
      )}
    </Stack>
  )
}

function SearchForm({ place, channel, mode }: Props & { mode: Mode }) {
  const account = useAccount()
  const [text, edit] = useState('')
  const [search, submit] = useState<{ q: string } | null>(null)
  const directory = mode === 'directory'
  const disabled = !directory && !text.trim()
  useEffect(() => {
    if (directory || !search) return
    return watchRemote(account, place.host, channel.id, event => {
      if (event && typeof event === 'object' && 'type' in event && event.type === 'resync')
        submit(null)
    })
  }, [account, place.host, channel.id, directory, search])
  const run = () => {
    if (!disabled) submit({ q: text.trim() })
  }
  return (
    <Surface pad="sm" radius="lg" gap="sm">
      <Row gap="xs" wrap lineGap="3xs" text="sm">
        {directory ? (
          'Public servers'
        ) : (
          <Covered what="channel" look="wrap-anywhere">
            #{channel.name}
          </Covered>
        )}
        <span className="min-w-0 wrap-anywhere">
          on <Name of={instanceAddress(place.host)} />
        </span>
        <HostChip host={place.host} />
      </Row>
      <TextField
        label={directory ? 'Server name (optional)' : 'Message text'}
        value={text}
        maxLength={directory ? 100 : undefined}
        autoComplete="off"
        onChange={e => {
          edit(e.target.value)
          submit(null)
        }}
        onKeyDown={e => {
          if (enterKey(e)) run()
        }}
      />
      <Button variant="filled" place="self-start" icon={Search} disabled={disabled} onClick={run}>
        {directory ? 'Search public servers' : 'Search messages'}
      </Button>
      {search && (
        <div className="max-h-80 overflow-y-auto overscroll-contain">
          {directory ? (
            <Directory host={place.host} search={search} />
          ) : (
            <Matches place={place} channel={channel.id} search={search} />
          )}
        </div>
      )}
    </Surface>
  )
}

type Location = { place: Place; channel: number }

function Matches({ place, channel, search }: Location & { search: { q: string } }) {
  const [load] = useAccountPages(
    (cursor, signal) => remoteSearchPage(place, channel, search.q, cursor, signal),
    hit => hit.message.id,
    [place.host, place.server, channel, search],
    { expiresAt: hit => hit.message.expires_at }
  )
  const [open, select] = useState<number | null>(null)
  return (
    <Loaded load={load} what="matching messages" empty="No matching messages in this channel.">
      {pages => (
        <Stack gap="sm">
          {pages.items.map(hit => (
            <Surface key={hit.message.id} pad="sm" radius="lg" gap="xs">
              <MatchText host={place.host} message={hit.message} />
              <Button
                place="self-start"
                aria-expanded={open === hit.message.id}
                onClick={() => select(open === hit.message.id ? null : hit.message.id)}
              >
                {open === hit.message.id
                  ? 'Hide context'
                  : hit.message.thread_root_id
                    ? 'Show thread context'
                    : 'Show context'}
              </Button>
              {open === hit.message.id && <Context place={place} channel={channel} hit={hit} />}
            </Surface>
          ))}
          <More pages={pages} label="More matches" />
        </Stack>
      )}
    </Loaded>
  )
}

export function MatchText({ host, message }: { host: string; message: Message }) {
  const account = useAccount()
  const by = remoteUsername(message.author.username, host)
  const own = useStore(s => by === s.me?.username + '@' + (homeHost(s) || account.conn.host))
  return (
    <Stack gap="2xs">
      <Row gap="xs" align="baseline" wrap lineGap="3xs">
        <Name as="strong" of={handleName(by, own)} look="text-sm wrap-anywhere" />
        {Math.abs(message.created_at) <= STAMP_MAX && (
          <ShortTime
            ts={message.created_at}
            className="max-w-full text-xs wrap-anywhere text-on-surface-variant tabular-nums"
          />
        )}
      </Row>
      {message.content.trim() && (
        <Covered what="preview" as="p" look="wrap-anywhere whitespace-pre-wrap text-sm">
          <Masked own={own} text={message.content} />
        </Covered>
      )}
    </Stack>
  )
}

function Context({ place, channel, hit }: Location & { hit: SearchResult }) {
  const account = useAccount()
  const [load] = useAccountPages(
    (_, signal) => matchContext(account, place, channel, hit, signal),
    m => m.id,
    [place.host, place.server, channel, hit],
    { expiresAt: m => m.expires_at }
  )
  return (
    <Loaded load={load} what="message context" empty="This message is no longer available.">
      {pages => (
        <Stack gap="sm">
          {pages.items.map(m => (
            <Stack gap="xs" key={m.id}>
              {m.id === hit.message.id && <Note>Matching message</Note>}
              <MatchText host={place.host} message={m} />
              {m.media && <RemoteAttachment host={place.host} message={m.id} media={m.media} />}
            </Stack>
          ))}
        </Stack>
      )}
    </Loaded>
  )
}

function Directory({ host, search }: { host: string; search: { q: string } }) {
  const account = useAccount()
  const [invite, choose] = useState<RemoteInvite | null>(null)
  const previews = useStore(s => s.settings.asset_previews)
  const [load] = useAccountPages(
    (cursor, signal) => publicServers(account, host, search.q, cursor, signal),
    row => row.server,
    [host, search]
  )
  if (invite)
    return (
      <Stack gap="sm">
        <Button icon={ArrowLeft} place="self-start" onClick={() => choose(null)}>
          Back to public servers
        </Button>
        {previews ? <RemoteInviteCard invite={invite} /> : <OpenRemote invite={invite} site />}
      </Stack>
    )
  return (
    <Loaded load={load} what="public servers" empty="No public servers found.">
      {pages => (
        <Stack gap="xs">
          {pages.items.map(row => (
            <ListRow
              key={row.server}
              label={<Name of={serverCalled(row.name, false)} />}
              description={
                <>
                  {row.description && <Covered what="about">{row.description} · </Covered>}
                  {row.members} members · {row.online} online
                </>
              }
              wrap
              onClick={() => {
                connections(account).outbox({ host })
                choose(row.invite)
              }}
            />
          ))}
          <More pages={pages} label="More public servers" />
        </Stack>
      )}
    </Loaded>
  )
}
