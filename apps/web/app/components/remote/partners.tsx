'use client'

import { useState } from 'react'
import { RefreshCw } from 'lucide-react'
import type { Partner } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { instanceAddress, serverCalled } from '../../lib/names'
import { homeHost, serverHost } from '../../lib/remote/servers'
import { useStore } from '../../lib/store'
import { fullTimeOf, STAMP_MAX } from '../../lib/timestamps'
import type { ReAuthBody } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useRefreshOn } from '../loaded'
import { Name, NameInput } from '../name'
import { SignInLinks } from '../sso/sign_in_methods'
import { fieldCls, Note } from '../ui'

const holdsSlot = (row: Partner) =>
  ['offered', 'joining', 'verifying', 'live', 'paused'].includes(row.state)

const stateLabel = new Map([
  ['offered', 'Waiting for the partner'],
  ['joining', 'Syncing shared history'],
  ['verifying', 'Verifying signed history'],
  ['live', 'Live'],
  ['paused', 'Sync paused'],
  ['leaving', 'Stopping'],
  ['stopped', 'Stopped'],
  ['refused', 'Refused'],
])

type Change = { host: string; action: 'add' | 'remove'; refused?: boolean }
export const shareContext = (server: string, change: Change) =>
  JSON.stringify([change.action, server.toLowerCase(), change.host])

export function Partners({ server, disabled }: { server: string; disabled: boolean }) {
  const account = useAccount()
  const home = useStore(homeHost) || account.conn.host
  const [text, setText] = useState('')
  const [change, setChange] = useState<Change | null>(null)
  const [load, source] = useAccountSource(
    signal => ask.call(ops.list_partners, { path: { name: server }, signal }),
    [server]
  )
  useRefreshOn(source, { front: true })
  const host = serverHost(text)
  const signal = account.lifetime.sessionMark()
  const confirm = async (reauth: ReAuthBody) => {
    if (!change || signal.aborted || (disabled && change.action === 'add')) return
    const { action, host } = change
    const answer = await sendTo(
      account,
      action === 'add'
        ? ask.call(ops.add_partner, { path: { name: server }, body: { host, reauth }, signal })
        : ask.call(ops.remove_partner, { path: { name: server, host }, body: { reauth }, signal })
    )
    if (signal.aborted) return
    setChange(null)
    setText('')
    source.change(() => answer)
  }

  return (
    <Stack gap="sm">
      <Row gap="sm" justify="between" wrap>
        <h3 className="font-medium">Partners</h3>
        <Button icon={RefreshCw} onClick={source.refresh}>
          Refresh
        </Button>
      </Row>
      {disabled && <Note>Sharing servers is turned off for this site.</Note>}
      <Note>
        Each partner stores a copy of the shared server. Changes pass through{' '}
        <Name of={instanceAddress(home)} look="break-all" />. Each holder needs a database
        encryption key. New partners verify the signed member and channel history before syncing
        messages.
      </Note>
      <Loaded load={load} what="server partners">
        {partners => {
          const { items } = partners
          const maxPartners =
            'max_partners' in partners && typeof partners.max_partners === 'number'
              ? partners.max_partners
              : null
          const count = items.filter(holdsSlot).length
          const existing = items.find(row => row.host === host)
          return (
            <Stack gap="sm">
              <Note>
                {maxPartners === null
                  ? `${count} partner slots in use`
                  : `${count} of ${maxPartners} partner slots in use`}
                , including pending offers.
              </Note>
              {maxPartners !== null && count >= maxPartners && (
                <Note>
                  Remove a partner or cancel a pending offer to make room for another instance.
                </Note>
              )}
              {items.map((row, i) => (
                <PartnerRow
                  key={JSON.stringify([row.host, i])}
                  row={row}
                  remove={() =>
                    setChange({
                      action: 'remove',
                      host: row.host,
                      refused: row.state === 'refused',
                    })
                  }
                />
              ))}
              {!disabled && (maxPartners === null || count < maxPartners) && (
                <>
                  {existing && (
                    <Note>
                      <Name of={instanceAddress(existing.host)} look="break-all" />{' '}
                      {existing.state === 'refused'
                        ? 'declined the offer.'
                        : 'is already on the list.'}
                    </Note>
                  )}
                  <Row gap="sm" wrap>
                    <NameInput
                      aria-label="Partner instance"
                      placeholder="chat.example.org"
                      value={text}
                      autoComplete="off"
                      spellCheck={false}
                      autoCapitalize="none"
                      className={`min-w-0 flex-1 ${fieldCls}`}
                      onChange={e => setText(e.target.value)}
                    />
                    <Button
                      variant="tonal"
                      disabled={!host || host === home || !!existing}
                      onClick={() => {
                        if (host) setChange({ action: 'add', host })
                      }}
                    >
                      Add partner
                    </Button>
                  </Row>
                </>
              )}
            </Stack>
          )
        }}
      </Loaded>
      {change && (change.action === 'remove' || !disabled) && (
        <ShareConfirmation
          key={shareContext(server, change)}
          server={server}
          change={change}
          confirm={confirm}
          cancel={() => setChange(null)}
        />
      )}
    </Stack>
  )
}

export function PartnerRow({ row, remove }: { row: Partner; remove: () => void }) {
  return (
    <Surface gap="sm" row pad="sm" radius="lg">
      <Stack gap="2xs" place="min-w-0 flex-1">
        <Name of={instanceAddress(row.host)} look="break-all" />
        <Note>{stateLabel.get(row.state) ?? 'Unknown state'}</Note>
        {row.last_ok !== null && Math.abs(row.last_ok) <= STAMP_MAX && (
          <Note>Last sync {fullTimeOf(row.last_ok)}</Note>
        )}
        {row.reason && (
          <Covered what="value" look="text-xs wrap-anywhere">
            {row.reason}
          </Covered>
        )}
      </Stack>
      {(holdsSlot(row) || row.state === 'refused') && (
        <Button variant="danger" onClick={remove}>
          {row.state === 'refused' ? 'Dismiss' : 'Remove partner'}
        </Button>
      )}
    </Surface>
  )
}

function ShareConfirmation({
  server,
  change,
  confirm,
  cancel,
}: {
  server: string
  change: Change
  confirm: (reauth: ReAuthBody) => Promise<void>
  cancel: () => void
}) {
  const adding = change.action === 'add'
  return (
    <Surface gap="md" pad="md" radius="lg" text="sm">
      <p className="font-medium wrap-anywhere">
        {adding ? 'Share' : change.refused ? 'Dismiss the offer to share' : 'Stop sharing'}{' '}
        <Name of={serverCalled(server)} /> with <Name of={instanceAddress(change.host)} />?
      </p>
      <p>
        {adding
          ? 'The partner will receive the member list, channels, shared message history and attachments. Its operator can read and keep that copy, even if you later delete messages or stop sharing.'
          : change.refused
            ? 'The partner declined the offer. Dismissing it leaves other partners unchanged.'
            : 'This partner stops receiving changes. It can keep a read-only copy, including messages you delete later. You can invite it again only after you end all sharing and start over.'}
      </p>
      <SignInLinks>
        {(links, list) => (
          <>
            {list.notice}
            <ReAuthPrompt
              purpose="server_share"
              context={shareContext(server, change)}
              links={links ?? []}
              onBody={confirm}
            />
          </>
        )}
      </SignInLinks>
      <Button place="self-end" onClick={cancel}>
        Cancel
      </Button>
    </Surface>
  )
}
