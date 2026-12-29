'use client'

import { useCallback, useEffect, useState } from 'react'
import { ArrowLeft, Globe, LogOut, Plus, RefreshCw } from 'lucide-react'
import type { RemoteMembership } from '../../lib/api/gen'
import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { readLocal, writeLocal } from '../../lib/instances'
import type { RemoteInvite } from '../../lib/invite'
import type { Pages } from '../../lib/load'
import { accountLabel, instanceAddress, labelList, labelWith, serverCalled } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import {
  homeHost,
  inviteJoin,
  joinDisabled,
  joinRemote,
  leaveRemote,
  membershipPages,
  pastedJoin,
  placeKey,
  serverHost,
  stateLine,
  supportsRemote,
  type Join,
  type Place,
  type RemoteDialog,
} from '../../lib/remote/servers'
import { countLabel, counts } from '../../lib/remote/unread'
import { errorText, useStore } from '../../lib/store'
import { unreadTarget } from '../../lib/unread_edges'
import { Button, CheckRow, ListRow, Pill, Select, Tile } from '../controls'
import { AccountLabel, InstanceChip } from '../instance_badge'
import { Stack, Row, Surface } from '../layout'
import { Loaded, More, Refreshed, useAction, useRefreshOn } from '../loaded'
import { Name, NameInput, useNameLabels } from '../name'
import { RailPingBadge } from '../ping_badge'
import { UnreadDot } from '../rail_tile'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError, Note } from '../ui'
import { RemoteChat } from './chat'

const empty: Join = { host: '', server: '', credential: 'open', value: '' }

function useMemberships() {
  const source = membershipPages(useAccount())
  return [useLive(source), source] as const
}

export function RemoteRail() {
  const enabled = useStore(supportsRemote)
  return enabled ? <JoinedTiles /> : null
}

function JoinedTiles() {
  const [load, source] = useMemberships()
  const account = useAccount()
  const say = useNameLabels()
  useRefreshOn(source, { front: true })
  useEffect(
    () =>
      account.store.subscribe((now, before) => {
        if (now.wsStatus === 'green' && before.wsStatus !== 'green') source.refresh()
      }),
    [account, source]
  )
  // Only the open channel has a live subscription. Poll the account's local
  // summaries for the other channels while the rail is in the foreground.
  useEffect(
    () =>
      account.time.every(60_000, () => {
        if (document.visibilityState === 'visible' && account.mode === 'shown') source.refresh()
      }),
    [account, source]
  )
  return (
    <Refreshed<Pages<RemoteMembership> | null> load={load} known={null}>
      {pages =>
        pages && (
          <>
            {pages.items
              .filter(row => row.state !== 'refused')
              .map(row => {
                const { unread, mentions } = counts(row)
                const totals = countLabel(row)
                return (
                  <Tile
                    key={placeKey(row)}
                    data-unread-target={unreadTarget(unread > 0, mentions > 0)}
                    tone="idle"
                    label={say.line('Server on another instance', () => {
                      const name = labelWith`${say(serverCalled(row.server, false))} on ${say(instanceAddress(row.host))}`
                      return totals ? labelList([name, totals], ', ') : name
                    })}
                    onClick={() => {
                      if (client.shown() !== account) client.show(account)
                      account.store.getState().openDialog({
                        kind: 'remote_servers',
                        place:
                          row.state === 'active'
                            ? { host: row.host, server: row.server }
                            : undefined,
                      })
                    }}
                  >
                    <Name of={serverCalled(row.server.slice(0, 2), false)} look="font-medium" />
                    <Globe
                      size={15}
                      aria-hidden
                      className="absolute bottom-0 left-0 rounded-full bg-surface-container text-tertiary"
                    />
                    {mentions ? <RailPingBadge count={mentions} /> : unread > 0 && <UnreadDot />}
                  </Tile>
                )
              })}
            <More pages={pages} auto />
          </>
        )
      }
    </Refreshed>
  )
}

export function JoinHere({ invite }: { invite: RemoteInvite }) {
  const account = useAccount()
  const enabled = useStore(supportsRemote)
  const disabled = useStore(joinDisabled)
  const home = useStore(homeHost) || account.conn.host
  const username = useStore(s => s.me?.username)
  const join = inviteJoin(invite, home)
  if (!enabled || disabled || !username || !join) return null
  return (
    <Button
      icon={Globe}
      variant="tonal"
      place="max-w-full self-start"
      onClick={() => {
        account.store.getState().openDialog({ kind: 'remote_servers', invite: () => join })
      }}
    >
      <span className="min-w-0 truncate">
        Join as <Name of={accountLabel(username + '@' + home)} />
      </span>
    </Button>
  )
}

type Page = { kind: 'list' } | { kind: 'join'; seed: Join } | { kind: 'open'; place: Place }
const startPage = (request: RemoteDialog): Page =>
  request.invite
    ? { kind: 'join', seed: request.invite() }
    : request.place
      ? { kind: 'open', place: request.place }
      : { kind: 'list' }
export function RemoteServers({ request }: { request: RemoteDialog }) {
  const account = useAccount()
  const enabled = useStore(supportsRemote)
  const close = useStore(s => s.closeDialog)
  const [seen, setSeen] = useState(request)
  const [page, setPage] = useState<Page>(() => startPage(request))
  if (seen !== request) {
    setSeen(request)
    setPage(startPage(request))
  }
  const list = () => setPage({ kind: 'list' })
  const open = (place: Place) => setPage({ kind: 'open', place })
  const join = (seed: Join = empty) => setPage({ kind: 'join', seed })
  return (
    <Dialog
      title="Servers on other instances"
      onClose={close}
      size={page.kind === 'open' ? 'settings' : 'lg'}
      full
      actor={<AccountLabel />}
    >
      {!enabled ? (
        <Note>Sign in to an instance that supports remote servers.</Note>
      ) : page.kind === 'list' ? (
        <Directory open={open} join={join} />
      ) : (
        <Stack gap="md">
          <Row gap="sm" justify="between" wrap>
            <Button icon={ArrowLeft} onClick={list}>
              All servers
            </Button>
            {page.kind === 'open' && <Leave place={page.place} done={list} />}
          </Row>
          {page.kind === 'join' ? (
            <JoinForm seed={page.seed} open={open} />
          ) : (
            <OpenedServer key={account.renderKey + placeKey(page.place)} place={page.place} />
          )}
        </Stack>
      )}
    </Dialog>
  )
}

function OpenedServer({ place }: { place: Place }) {
  const [load, source] = useMemberships()
  const current = useCallback(() => source.fresh() && load === source.get(), [load, source])
  return (
    <Refreshed<Pages<RemoteMembership> | null> load={load} known={null} what="your membership">
      {(pages, notice) => {
        if (!pages) return notice || <Note>Checking your membership…</Note>
        const row = pages.items.find(m => placeKey(m) === placeKey(place))
        if (!row) {
          if (notice) return notice
          if (pages.more || pages.loadingMore || pages.refusal) return <More pages={pages} auto />
          return <Note>This server is no longer in your list.</Note>
        }
        const note = stateLine(row)
        return (
          <>
            {notice}
            {note ? (
              <Stack gap="xs" align="start">
                <Note>{note}</Note>
                <Button icon={RefreshCw} onClick={source.refresh}>
                  Check again
                </Button>
              </Stack>
            ) : (
              <RemoteChat key={row.joined_at} place={row} current={notice ? null : current} />
            )}
          </>
        )
      }}
    </Refreshed>
  )
}

function Directory({ open, join }: { open: (place: Place) => void; join: (seed?: Join) => void }) {
  const [load, source] = useMemberships()
  const disabled = useStore(joinDisabled)
  return (
    <Stack gap="md">
      <Row gap="sm" wrap justify="between">
        <Button variant="filled" icon={Plus} disabled={!!disabled} onClick={() => join()}>
          Join a server
        </Button>
        <Button icon={RefreshCw} onClick={source.refresh}>
          Refresh
        </Button>
      </Row>
      {disabled && <Note>{disabled}</Note>}
      <Loaded load={load} what="remote servers">
        {pages => (
          <>
            {!pages.items.length && (
              <Note>You haven&apos;t joined any servers on other instances yet.</Note>
            )}
            {pages.items.map(row => (
              <Membership key={placeKey(row)} row={row} open={open} join={join} />
            ))}
            <More pages={pages} label="Load more servers" />
          </>
        )}
      </Loaded>
    </Stack>
  )
}

export function Membership({
  row,
  open,
  join,
}: {
  row: RemoteMembership
  open: (place: Place) => void
  join: (seed: Join) => void
}) {
  const disabled = useStore(joinDisabled)
  const ended = ['refused', 'banned', 'removed'].includes(row.state)
  const note = stateLine(row)
  const totals = countLabel(row)
  return (
    <Surface gap="xs" pad="sm" radius="lg" look="@container">
      <ListRow
        leading={<Globe size={18} aria-hidden className="shrink-0 @max-[12rem]:hidden" />}
        wrap
        disabled={!!note || !!disabled}
        label={<Name of={serverCalled(row.server, false)} />}
        description={
          <>
            <Name of={instanceAddress(row.host)} />
            {totals && <span className="block @min-[16rem]:hidden">{totals}</span>}
          </>
        }
        trailing={
          totals && (
            <span className="hidden max-w-1/2 text-center @min-[16rem]:flex">
              <Pill tone={counts(row).mentions ? 'danger' : 'primary'}>{totals}</Pill>
            </span>
          )
        }
        chevron={!note && !disabled}
        onClick={() => open(row)}
      />
      {note && <Note>{note}</Note>}
      <Row gap="sm" justify="end" wrap>
        {(row.state === 'refused' ||
          (row.state === 'removed' && row.reason !== 'server_deleted')) &&
          !disabled && (
            <Button onClick={() => join({ ...empty, host: row.host, server: row.server })}>
              Try again
            </Button>
          )}
        <Leave place={row} dismiss={ended} />
      </Row>
    </Surface>
  )
}

function Leave({
  place,
  done,
  dismiss = false,
}: {
  place: Place
  done?: () => void
  dismiss?: boolean
}) {
  const account = useAccount()
  const confirm = useStore(s => s.askConfirm)
  const current = useConfirmation()
  const { run, busy, error } = useAction()
  const leave = () => {
    const mark = account.lifetime.sessionMark()
    const apply = () => {
      if (mark.aborted || !current()) return
      void run(
        async () => {
          await leaveRemote(account, place)
          if (!mark.aborted && current()) done?.()
        },
        { guard: account.lifetime.inSession, text: errorText }
      )
    }
    if (dismiss) return apply()
    const name = place.server + '@' + place.host
    confirm({
      title: 'Leave server?',
      body: `Leave ${name}? You may need another invitation to rejoin.`,
      bodyName: name,
      confirm: 'Leave server',
      action: apply,
    })
  }
  return (
    <Stack gap="xs">
      <Button variant="danger" icon={LogOut} busy={busy} onClick={leave}>
        {dismiss ? 'Dismiss' : 'Leave server'}
      </Button>
      <FieldError message={error} />
    </Stack>
  )
}

export function JoinForm({ seed, open }: { seed: Join; open: (place: Place) => void }) {
  const account = useAccount()
  const current = useConfirmation()
  const disabled = useStore(joinDisabled)
  const username = useStore(s => s.me?.username)
  const home = useStore(homeHost) || account.conn.host
  const [initial, setInitial] = useState(seed)
  const [join, setJoin] = useState(seed)
  const [remember, setRemember] = useState(false)
  if (initial !== seed) {
    setInitial(seed)
    setJoin(seed)
    setRemember(false)
  }
  const { run, busy, error, fail } = useAction()
  const host = serverHost(join.host)
  const name = join.server.trim()
  const key = 'rchat_remote_consent:' + JSON.stringify([account.conn.origin, username, home, host])
  const agreed = host && readLocal(key) === '1'
  const ready = host && host !== home && name && (join.credential === 'open' || join.value.trim())
  const submit = () =>
    run(
      async () => {
        if (!ready || disabled || !current()) return
        const mark = account.lifetime.sessionMark()
        const place = await joinRemote(account, join)
        if (mark.aborted || !current()) return
        if (remember) writeLocal(key, '1')
        open(place)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )

  return (
    <form
      onSubmit={e => {
        e.preventDefault()
        void submit()
      }}
    >
      <Stack gap="md">
        <Stack as="label" gap="xs" text="sm">
          Instance host or invite link
          <NameInput
            value={join.host}
            placeholder="chat.example.org"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            disabled={busy}
            onChange={e => {
              const raw = e.target.value
              const invite = pastedJoin(raw, home)
              setRemember(false)
              fail(null)
              // A credential copied from an invite belongs only to that host.
              setJoin(invite ?? { ...empty, server: join.server, host: raw })
            }}
          />
        </Stack>
        {join.host && (!host || host === home) && (
          <Note>Enter another instance&apos;s host or an HTTPS invite link.</Note>
        )}
        <Stack as="label" gap="xs" text="sm">
          Server name
          <NameInput
            value={join.server}
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            placeholder="gardeners"
            disabled={busy}
            onChange={e => setJoin({ ...join, server: e.target.value })}
          />
        </Stack>
        {!name && join.credential === 'code' && (
          <Note>This invite contains only a code. Enter the server name from the invitation.</Note>
        )}
        <Select
          label="Join with"
          disabled={busy}
          value={join.credential}
          onChange={e =>
            setJoin({
              ...join,
              credential:
                e.target.value === 'code'
                  ? 'code'
                  : e.target.value === 'password'
                    ? 'password'
                    : 'open',
              value: '',
            })
          }
        >
          <option value="open">Server name only</option>
          <option value="code">Invite code</option>
          <option value="password">Server password</option>
        </Select>
        {join.credential !== 'open' && (
          <Stack as="label" gap="xs" text="sm">
            {join.credential === 'code' ? 'Invite code' : 'Server password'}
            <NameInput
              type="password"
              autoComplete="off"
              value={join.value}
              disabled={busy}
              onChange={e => setJoin({ ...join, value: e.target.value })}
            />
          </Stack>
        )}
        {host && host !== home && (
          <Surface pad="md" radius="lg" gap="sm" text="sm">
            <Row gap="sm" wrap>
              Join as <Name of={accountLabel(username + '@' + home)} look="break-all" /> on{' '}
              <InstanceChip host={host} />
            </Row>
            {!agreed && (
              <>
                <p>
                  That instance will see your username, display name, avatar color and what you post
                  here. Your instance relays messages and can also read them.
                </p>
                <CheckRow
                  label={
                    <>
                      Remember my choice for <Name of={instanceAddress(host)} />
                    </>
                  }
                  checked={remember}
                  onChange={setRemember}
                />
              </>
            )}
            {join.credential !== 'open' && (
              <Note>
                Your instance will forward this server credential. Never enter your account password
                here.
              </Note>
            )}
          </Surface>
        )}
        <FieldError message={disabled || error} />
        <Button variant="filled" type="submit" busy={busy} disabled={!ready || !!disabled}>
          Join server
        </Button>
      </Stack>
    </form>
  )
}
