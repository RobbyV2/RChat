'use client'

import { useState } from 'react'
import { Ban, Plus } from 'lucide-react'
import type { ServerFederation, ServerHost } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { handleName, instanceAddress } from '../../lib/names'
import { serverHost } from '../../lib/remote/servers'
import { errorText, useStore } from '../../lib/store'
import { hasPerm, Perm } from '../../lib/types'
import { Button, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAccountSource, useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { FieldError, Note, fieldCls, useOwnServer } from '../ui'
import { Partners } from './partners'

export function ServerFederationSettings({ server, perms }: { server: string; perms: bigint }) {
  const owner = useOwnServer(server)
  const hold = useStore(s => s.settings.fed_servers_hold)
  const offline = useStore(s => s.settings.fed === false)
  return (
    <Stack gap="lg">
      {hasPerm(perms, Perm.ManageServer) && <Acceptance key={server} server={server} />}
      {hasPerm(perms, Perm.BanMembers) && (
        <HostList key={server + ':ban'} server={server} list="ban" />
      )}
      {owner && hold !== undefined && (
        <Partners key={server + ':partners'} server={server} disabled={offline || hold === 'off'} />
      )}
    </Stack>
  )
}

function Acceptance({ server }: { server: string }) {
  const mode = useStore(s => s.settings.fed_servers_in)
  const [load, source] = useAccountSource(
    signal => ask.call(ops.server_federation, { path: { name: server }, signal }),
    [server]
  )
  return (
    <Loaded load={load} what="membership settings">
      {value => (
        <Stack gap="lg">
          {mode === 'off' && <Note>This site has turned off members from other instances.</Note>}
          <AcceptanceForm
            key={JSON.stringify([value.members_in, value.remote_cap])}
            server={server}
            value={value}
            saved={next => source.change(() => next)}
          />
          {value.members_in === 'listed' && <HostList server={server} list="allow" />}
        </Stack>
      )}
    </Loaded>
  )
}

export function AcceptanceForm({
  server,
  value,
  saved,
}: {
  server: string
  value: ServerFederation
  saved: (next: ServerFederation) => void
}) {
  const account = useAccount()
  const [mode, setMode] = useState(value.members_in)
  const [limit, setLimit] = useState(String(value.remote_cap ?? ''))
  const { run, error, busy } = useAction()
  const cap = limit === '' ? null : Number(limit)
  const save = () =>
    run(
      async () => {
        const signal = account.lifetime.sessionMark()
        const next = await sendTo(
          account,
          ask.call(ops.update_server_federation, {
            path: { name: server },
            body: { members_in: mode, remote_cap: cap },
            signal,
          })
        )
        if (!signal.aborted) saved(next)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )

  return (
    <form
      onSubmit={e => {
        e.preventDefault()
        void save()
      }}
    >
      <Stack gap="sm">
        <h3 className="font-medium">Members from other instances</h3>
        <Note>
          People can join with the account they already have. Their instance can read the messages
          they see here.
        </Note>
        <Note>
          {value.counts.remote_members} members from {value.counts.hosts} other instances
        </Note>
        <Select
          label="Who can join"
          value={mode}
          disabled={busy}
          onChange={e => setMode(e.target.value)}
        >
          <option value="none">No other instances</option>
          <option value="listed">Only listed instances</option>
          <option value="any">Any instance this site allows</option>
        </Select>
        <TextField
          label="Maximum members from other instances"
          placeholder="Use site limit"
          type="number"
          min={0}
          step={1}
          value={limit}
          disabled={busy}
          onChange={e => setLimit(e.target.value)}
        />
        <FieldError message={error} />
        <Button
          place="self-end"
          variant="filled"
          type="submit"
          busy={busy}
          disabled={mode === value.members_in && cap === value.remote_cap}
        >
          Save
        </Button>
      </Stack>
    </form>
  )
}

function HostList({ server, list }: { server: string; list: 'ban' | 'allow' }) {
  const account = useAccount()
  const confirm = useStore(s => s.askConfirm)
  const [text, setText] = useState('')
  const [result, setResult] = useState('')
  const banning = list === 'ban'
  const title = banning ? 'Banned instances' : 'Listed instances'
  const [load, source] = useAccountPages<ServerHost>(
    (cursor, signal) =>
      ask.call(ops.server_federation_hosts, {
        path: { name: server },
        query: { list, cursor },
        signal,
      }),
    row => row.host,
    [server, list],
    { showEmpty: false }
  )
  const { run, busy, error, fail } = useAction()

  function change(host: string, remove: boolean) {
    const signal = account.lifetime.sessionMark()
    const apply = (reason?: string) => {
      if (signal.aborted) return
      void run(
        async () => {
          setResult('')
          const path = { name: server, host }
          const report = await sendTo(
            account,
            remove
              ? ask.call(ops.delete_server_federation_host, { path, body: { list }, signal })
              : ask.call(ops.put_server_federation_host, { path, body: { list, reason }, signal })
          )
          if (signal.aborted) return
          if (!remove) setText('')
          if (!remove && banning)
            setResult(`${report.banned} banned. ${report.outranked} stayed because of their rank.`)
          source.refresh()
        },
        { guard: account.lifetime.inSession, text: errorText }
      )
    }
    if (!banning) return apply()
    confirm({
      title: remove ? 'Lift the instance ban?' : 'Ban an instance?',
      bodyName: host,
      body: remove
        ? `People from ${host} banned by this rule can join again.`
        : `No one from ${host} can join. This also bans everyone from that instance you can moderate. Higher ranks stay.`,
      confirm: remove ? 'Unban instance' : 'Ban instance',
      reason: !remove,
      action: (_, reason) => apply(reason),
    })
  }

  return (
    <Stack gap="sm">
      <h3 className="font-medium">{title}</h3>
      <form
        onSubmit={e => {
          e.preventDefault()
          const host = serverHost(text)
          if (!host) return fail('Enter an instance host, such as chat.example.org.')
          change(host, false)
        }}
      >
        <Row gap="sm" wrap>
          <NameInput
            aria-label={banning ? 'Instance to ban' : 'Instance to allow'}
            placeholder="chat.example.org"
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            value={text}
            disabled={busy}
            onChange={e => setText(e.target.value)}
            className={`min-w-0 flex-1 ${fieldCls}`}
          />
          <Button
            type="submit"
            variant={banning ? 'danger' : 'tonal'}
            icon={banning ? Ban : Plus}
            disabled={busy || !text.trim()}
          >
            {banning ? 'Ban instance' : 'Add'}
          </Button>
        </Row>
      </form>
      <FieldError message={error} />
      {result && (
        <p role="status" className="text-sm">
          {result}
        </p>
      )}
      <Loaded load={load} what="instances">
        {pages => (
          <>
            {!pages.items.length && (
              <Note>{banning ? 'No banned instances.' : 'No listed instances yet.'}</Note>
            )}
            {pages.items.map(row => (
              <Surface key={row.host} row pad="sm" gap="sm" radius="lg">
                <Stack gap="2xs" place="flex-1 min-w-0">
                  <Name of={instanceAddress(row.host)} look="break-all" />
                  {row.set_by && (
                    <span className="text-xs text-on-surface-variant">
                      By <Name of={handleName(row.set_by)} />
                    </span>
                  )}
                  {row.reason && (
                    <Covered what="value" look="text-sm wrap-anywhere">
                      {row.reason}
                    </Covered>
                  )}
                </Stack>
                <Button disabled={busy} onClick={() => change(row.host, true)}>
                  {banning ? 'Unban' : 'Remove'}
                </Button>
              </Surface>
            ))}
            <More pages={pages} label="Load more instances" />
          </>
        )}
      </Loaded>
    </Stack>
  )
}
