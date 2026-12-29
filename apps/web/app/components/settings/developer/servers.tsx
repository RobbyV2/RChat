'use client'

import { useState } from 'react'
import type { ServerApplication } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { serverCalled, serverName } from '../../../lib/names'
import { errorText } from '../../../lib/slices/ctx'
import { Button, RadioRow } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useAction, useRefreshOn, useRefreshWhen } from '../../loaded'
import { Name } from '../../name'
import { ApplicationIdentity } from '../../oauth/application_permissions'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog, FieldError, Masked } from '../../ui'
import type { Editor } from './editor'
import { ProposalCard } from './proposal'

export function ApplicationServers({ editor }: { editor: Editor }) {
  const account = useAccount()
  const joined = useStore(s => s.me?.servers)
  const [server, select] = useState('')
  const { id } = editor.detail.application
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_servers, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, editor.revision)
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <h3 className="font-medium">Server seat and endorsements</h3>
      <p className="text-sm">
        One server can share ownership with a single vote. An endorsement gives no access and
        expires when the application’s identity, owners or sign-in addresses change.
      </p>
      <Loaded load={load} what="server requests">
        {rows => (
          <Stack gap="sm">
            {!rows.length && <p>No server requests.</p>}
            {rows.map(row => (
              <Row gap="sm" wrap key={row.kind + row.server}>
                <Stack gap="2xs" place="grow basis-40">
                  <Name of={serverCalled(row.server)} />
                  <span className="text-sm text-on-surface-variant">
                    {row.kind} · {row.status}
                  </span>
                </Stack>
                {editor.owner && row.kind === 'endorsement' && (
                  <Button
                    onClick={() =>
                      editor.confirm(
                        'Withdraw endorsement',
                        'Remove this request or endorsement from the application.',
                        () =>
                          sendTo(
                            account,
                            ask.call(ops.withdraw_endorsement, { path: { id, server: row.server } })
                          )
                      )
                    }
                  >
                    Withdraw
                  </Button>
                )}
              </Row>
            ))}
            {editor.owner && !!joined?.length && (
              <Stack as="fieldset" gap="xs">
                <legend className="text-sm font-medium">Ask a server you belong to</legend>
                {joined.map(s => (
                  <RadioRow
                    name="application-server"
                    key={s.name}
                    checked={server === s.name}
                    label={<Name of={serverName(s)} />}
                    onChange={() => select(s.name)}
                  />
                ))}
                <Row gap="sm" wrap>
                  <Button
                    disabled={!server || rows.some(r => r.kind === 'seat')}
                    onClick={() =>
                      editor.apply(() =>
                        sendTo(
                          account,
                          ask.call(ops.request_seat, { path: { id }, body: { server } })
                        )
                      )
                    }
                  >
                    Offer ownership seat
                  </Button>
                  <Button
                    disabled={
                      !server || rows.some(r => r.kind === 'endorsement' && r.server === server)
                    }
                    onClick={() =>
                      editor.apply(() =>
                        sendTo(
                          account,
                          ask.call(ops.request_endorsement, { path: { id }, body: { server } })
                        )
                      )
                    }
                  >
                    Ask for endorsement
                  </Button>
                </Row>
              </Stack>
            )}
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}

function SeatVotes({ name, app }: { name: string; app: string }) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const [load, source] = useAccountSource(
    () => ask.call(ops.seat_proposals, { path: { name, app } }),
    [name, app]
  )
  useRefreshOn(source, { front: true })
  const vote = (key: number, yes: boolean) =>
    void run(
      async () => {
        if (!current()) return
        await sendTo(account, ask.call(ops.vote_seat, { path: { name, app, key }, body: { yes } }))
        if (current()) source.refresh()
      },
      { text: errorText }
    )
  return (
    <Stack as="fieldset" disabled={busy} gap="sm">
      <legend className="font-medium">Vote for this server</legend>
      <Loaded load={load} what="proposals" empty="No open proposals.">
        {items =>
          items.length ? (
            items.map(p => <ProposalCard key={p.id} proposal={p} vote={yes => vote(p.id, yes)} />)
          ) : (
            <p>No open proposals.</p>
          )
        }
      </Loaded>
      <FieldError message={error} />
    </Stack>
  )
}

function Review({
  row,
  accept,
  close,
  refresh,
}: {
  row: ServerApplication
  accept: boolean
  close(): void
  refresh(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const path = { name: row.server, app: row.id }
  const [load] = useAccountSource(
    () => ask.call(ops.application_card, { path: { id: row.id } }),
    [row.id]
  )
  const seat = row.kind === 'seat'
  const confirm = () =>
    void run(
      async () => {
        if (!current()) return
        if (seat) {
          if (accept) await sendTo(account, ask.call(ops.accept_seat, { path }))
          else await sendTo(account, ask.call(ops.remove_seat, { path }))
        } else {
          if (accept) await sendTo(account, ask.call(ops.accept_endorsement, { path }))
          else await sendTo(account, ask.call(ops.withdraw_server_endorsement, { path }))
        }
        if (current()) {
          close()
          refresh()
        }
      },
      { text: errorText }
    )
  const title = accept
    ? seat
      ? 'Accept ownership seat'
      : 'Confirm endorsement'
    : row.status === 'pending'
      ? 'Decline request'
      : seat
        ? 'Leave ownership seat'
        : 'Withdraw endorsement'
  return (
    <Dialog
      layer="confirm"
      title={title}
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="md">
        <Loaded load={load} what="the application">
          {card => (
            <>
              <ApplicationIdentity application={card} />
              <p>
                {seat
                  ? 'Managers who do not own this application share one vote for the server.'
                  : 'People who can see this server can see its endorsement. This grants no permissions.'}
              </p>
              <Row gap="sm" wrap justify="end">
                <Button disabled={busy} onClick={close}>
                  Cancel
                </Button>
                <Button disabled={busy} variant={accept ? 'filled' : 'danger'} onClick={confirm}>
                  {title}
                </Button>
              </Row>
            </>
          )}
        </Loaded>
        <FieldError message={error} />
      </Stack>
    </Dialog>
  )
}

export function ServerApplications({ name }: { name: string }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.server_applications, { path: { name } }),
    [name]
  )
  const [review, set] = useState<{ row: ServerApplication; accept: boolean } | null>(null)
  useRefreshOn(source, { front: true })
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Loaded
        load={load}
        what="application requests"
        empty="No applications have asked this server."
      >
        {items =>
          items.length ? (
            items.map(row => (
              <Surface key={row.id + row.kind} tone="low" radius="lg" pad="md" gap="sm">
                <Stack gap="2xs">
                  <strong>
                    <Masked text={row.name} />
                  </strong>
                  <p className="text-sm text-on-surface-variant">
                    {row.kind} · {row.status}
                  </p>
                </Stack>
                {row.can_vote && <SeatVotes name={name} app={row.id} />}
                {row.kind === 'seat' && row.status === 'active' && !row.can_vote && (
                  <p>You already vote as an owner.</p>
                )}
                <Row gap="sm" wrap>
                  {row.status !== 'active' && (
                    <Button variant="filled" onClick={() => set({ row, accept: true })}>
                      {row.status === 'lapsed' ? 'Review again' : 'Review request'}
                    </Button>
                  )}
                  <Button onClick={() => set({ row, accept: false })}>
                    {row.status === 'pending'
                      ? 'Decline'
                      : row.kind === 'seat'
                        ? 'Leave seat'
                        : 'Withdraw'}
                  </Button>
                </Row>
              </Surface>
            ))
          ) : (
            <p>No applications have asked this server.</p>
          )
        }
      </Loaded>
      {review && <Review {...review} close={() => set(null)} refresh={() => source.refresh()} />}
    </Stack>
  )
}
