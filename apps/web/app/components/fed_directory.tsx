'use client'

import { useState } from 'react'
import { ask, asked, ops } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { connections } from '../lib/fed/connections'
import { directoryEnabled, directoryHost } from '../lib/fed/lookup'
import { inviteUrl, type RemoteInvite } from '../lib/invite'
import { enterKey } from '../lib/keys'
import { instanceAddress, serverCalled } from '../lib/names'
import { Button, ListRow, TextField } from './controls'
import { OpenRemote, RemoteInviteCard } from './invite_card'
import { Row, Stack } from './layout'
import { Loaded, More, useAccountPages } from './loaded'
import { Name, NameInput } from './name'
import { FieldError, smallFieldCls } from './ui'

function Results({ host, q }: { host: string; q: string }) {
  const account = useAccount()
  const [invite, choose] = useState<RemoteInvite | null>(null)
  const previews = useStore(s => s.settings.asset_previews)
  const [load] = useAccountPages(
    (cursor, signal) =>
      asked(
        ask.call(ops.fed_directory, { path: { host }, query: { q, cursor }, signal }),
        page => ({ items: page.servers, next: page.next })
      ),
    row => row.server,
    [host, q]
  )
  if (invite)
    return (
      <Stack gap="xs">
        <Button place="self-start" onClick={() => choose(null)}>
          Back to results
        </Button>
        {previews ? <RemoteInviteCard invite={invite} /> : <OpenRemote invite={invite} site />}
      </Stack>
    )
  return (
    <Loaded load={load} what="this directory" empty="No public servers found.">
      {pages => (
        <Stack gap="xs">
          <p className="text-xs text-on-surface-variant">
            Public servers on <Name of={instanceAddress(host)} />
          </p>
          {pages.items.map(server => (
            <ListRow
              key={server.server}
              label={<Name of={serverCalled(server.name)} />}
              description={server.members + ' members · ' + server.online + ' online'}
              onClick={() => {
                const origin = 'https://' + host
                // A directory lookup can be the first successful Hello.
                connections(account).outbox({ host })
                choose({
                  origin,
                  server: server.server,
                  password: null,
                  url: inviteUrl(server.server, null, origin),
                })
              }}
            />
          ))}
          <More pages={pages} />
        </Stack>
      )}
    </Loaded>
  )
}

// No network requests while a person is still editing the destination.
export function FedDirectorySearch() {
  const account = useAccount()
  const enabled = useStore(directoryEnabled)
  const [site, setSite] = useState('')
  const [query, setQuery] = useState('')
  const [problem, setProblem] = useState(false)
  const [search, setSearch] = useState<{ host: string; q: string } | null>(null)
  if (!enabled) return null
  const submit = () => {
    const host = directoryHost(account, site)
    setProblem(!host)
    setSearch(host ? { host, q: query.trim() } : null)
  }
  return (
    <Stack gap="sm">
      <label className="text-sm">
        Instance host
        <NameInput
          className={smallFieldCls}
          placeholder="chat.example"
          autoCapitalize="none"
          autoCorrect="off"
          value={site}
          onChange={e => {
            setSite(e.target.value)
            setProblem(false)
            setSearch(null)
          }}
          onKeyDown={e => {
            if (enterKey(e)) submit()
          }}
        />
      </label>
      <TextField
        label="Server name (optional)"
        value={query}
        maxLength={100}
        onChange={e => {
          setQuery(e.target.value)
          setSearch(null)
        }}
        onKeyDown={e => {
          if (enterKey(e)) submit()
        }}
      />
      <Row gap="sm">
        <Button variant="filled" onClick={submit} disabled={!site.trim()}>
          Search public servers
        </Button>
      </Row>
      {problem && <FieldError message="Enter another instance’s public host name." />}
      {search && <Results key={JSON.stringify(search)} {...search} />}
    </Stack>
  )
}
