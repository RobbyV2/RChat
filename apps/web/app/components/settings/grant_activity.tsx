'use client'
import { useMemo, useState } from 'react'
import type { GrantActivity } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { scopeDef } from '../../lib/identity/consent'
import {
  actionName,
  activityPage,
  days,
  mergeActivity,
  messageLink,
  older,
} from '../../lib/identity/grants'
import { errorText } from '../../lib/slices/ctx'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { Loaded, useAccountRequest, useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { FieldError } from '../ui'

function History({ id, initial }: { id: number; initial: GrantActivity }) {
  const account = useAccount()
  const current = useConfirmation()
  const { run, busy, error } = useAction()
  const [page, set] = useState(initial)
  const servers = useStore(s => s.servers)
  const channels = useMemo(() => {
    const names = new Map<string, string>()
    for (const server of Object.values(servers)) {
      for (const channel of server.channels)
        names.set('channels/' + channel.id, server.name + ' #' + channel.name)
    }
    return names
  }, [servers])
  const place = (key: string | null) =>
    key ? <Covered what="place"> · {channels.get(key) ?? key.replace('/', ' ')}</Covered> : null
  const groups = useMemo(() => days(page), [page])
  const more = () =>
    void run(
      async () => {
        if (!current()) return
        const next = await sendTo(
          account,
          ask.call(ops.application_activity, { path: { id }, query: activityPage(page) })
        )
        if (current()) set(mergeActivity(page, next))
      },
      { text: errorText }
    )
  const open = (id: number) => {
    if (!current()) return
    const s = account.store.getState()
    s.closeDialog()
    void s.openMessage(id)
  }
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">
        Activity from the last 90 days. Dates and times use UTC.
      </p>
      {page.counts_only && <p>Only daily counts are kept for this application.</p>}
      {!groups.length && <p>No activity in the last 90 days.</p>}
      {groups.map(group => (
        <Stack as="section" gap="sm" key={group.day}>
          <h3 className="font-medium">
            {new Date(group.day * 86400000).toLocaleDateString(undefined, {
              timeZone: 'UTC',
              dateStyle: 'long',
            })}
          </h3>
          {group.writes.map(write => {
            const message = messageLink(write)
            return (
              <Row gap="sm" key={write.id} wrap>
                <span className="text-sm tabular-nums text-on-surface-variant">
                  {new Date(write.at * 1000).toLocaleTimeString(undefined, {
                    timeZone: 'UTC',
                    timeStyle: 'short',
                  })}
                </span>
                <span>
                  {actionName(write.action)}
                  {place(write.place)}
                </span>
                {message !== null && (
                  <Button size="sm" onClick={() => open(message)}>
                    Open
                  </Button>
                )}
              </Row>
            )
          })}
          {group.counts.map(row => (
            <p key={JSON.stringify([row.action, row.place])}>
              {actionName(row.action)} · {row.count.toLocaleString()}{' '}
              {row.count === 1 ? 'action' : 'actions'}
              {place(row.place)}
            </p>
          ))}
          {group.reads.map(row => (
            <p key={row.scope} className="text-sm text-on-surface-variant">
              {row.count.toLocaleString()} {row.count === 1 ? 'read' : 'reads'} ·{' '}
              {scopeDef(row.scope)?.line ?? row.scope}
            </p>
          ))}
        </Stack>
      ))}
      {error && <FieldError message={error} />}
      {older(page) && (
        <Button place="self-start" onClick={more} disabled={busy}>
          Show older activity
        </Button>
      )}
    </Stack>
  )
}

export function GrantHistory({ id }: { id: number }) {
  const load = useAccountRequest(
    () => ask.call(ops.application_activity, { path: { id }, query: {} }),
    [id]
  )
  return (
    <Loaded load={load} what="application activity">
      {initial => <History id={id} initial={initial} />}
    </Loaded>
  )
}
