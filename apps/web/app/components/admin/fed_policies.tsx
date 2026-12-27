'use client'

import { useState } from 'react'
import type { ServerPolicy } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { instanceAddress } from '../../lib/names'
import { serverHost } from '../../lib/remote/servers'
import { errorText } from '../../lib/store'
import { Button, Select } from '../controls'
import { Stack, Row, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { FieldError, Note, fieldCls } from '../ui'

type Service = 'servers.in' | 'servers.out' | 'servers.hold'
export function ServerPolicies({ service }: { service: Service }) {
  const active = useStore(
    s =>
      !!s.me?.is_site_admin &&
      !s.guest &&
      !!s.instance &&
      'fed' in s.instance &&
      !!s.instance.fed &&
      !!s.settings.fed
  )
  return active ? <PolicyEditor service={service} /> : null
}

function PolicyEditor({ service }: { service: Service }) {
  const account = useAccount()
  const [text, setText] = useState('')
  const [kind, setKind] = useState('host')
  const [policy, setPolicy] = useState('allow')
  const { run, error, busy, fail } = useAction()
  const [load, source] = useAccountPages<ServerPolicy>(
    (cursor, signal) => ask.call(ops.server_policies, { query: { service, cursor }, signal }),
    row => JSON.stringify([row.kind, row.pattern]),
    [service],
    { showEmpty: false }
  )
  function save(row?: ServerPolicy) {
    const pattern = row?.pattern ?? serverHost(text)
    if (!pattern || (!row && kind === 'domain' && pattern.includes(':')))
      return fail('Enter a host or a domain without its URL.')
    const signal = account.lifetime.sessionMark()
    void run(
      async () => {
        const path = { pattern }
        await sendTo(
          account,
          row
            ? ask.call(ops.delete_server_policy, {
                path,
                body: { service, kind: row.kind },
                signal,
              })
            : ask.call(ops.put_server_policy, { path, body: { service, kind, policy }, signal })
        )
        if (signal.aborted) return
        if (!row) setText('')
        source.refresh()
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }
  return (
    <Stack gap="sm">
      <h4 className="text-sm font-medium">
        {service === 'servers.in'
          ? 'Incoming membership rules'
          : service === 'servers.out'
            ? 'Outgoing membership rules'
            : 'Server sharing rules'}
      </h4>
      <Note>
        Allow specific hosts or whole domains when using a list. A site-wide block always applies.
      </Note>
      <form
        onSubmit={e => {
          e.preventDefault()
          save()
        }}
      >
        <Row wrap gap="sm">
          <Select
            label="Match"
            labelShown={false}
            value={kind}
            disabled={busy}
            onChange={e => setKind(e.target.value)}
          >
            <option value="host">Host</option>
            <option value="domain">Domain</option>
          </Select>
          <NameInput
            aria-label={kind === 'host' ? 'Instance host' : 'Registrable domain'}
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            className={`min-w-0 flex-1 ${fieldCls}`}
            placeholder={kind === 'host' ? 'chat.example.org' : 'example.org'}
            value={text}
            disabled={busy}
            onChange={e => setText(e.target.value)}
          />
          <Select
            label="Rule"
            labelShown={false}
            value={policy}
            disabled={busy}
            onChange={e => setPolicy(e.target.value)}
          >
            <option value="allow">Allow</option>
            <option value="block">Block</option>
          </Select>
          <Button type="submit" variant="tonal" disabled={busy || !text.trim()}>
            Save rule
          </Button>
        </Row>
      </form>
      <FieldError message={error} />
      <Loaded load={load} what="server rules">
        {pages => (
          <>
            {!pages.items.length && <Note>No rules yet.</Note>}
            {pages.items.map(row => (
              <Surface
                key={JSON.stringify([row.kind, row.pattern])}
                pad="sm"
                gap="sm"
                row
                radius="lg"
              >
                <Stack gap="2xs" place="min-w-0 flex-1">
                  <Name of={instanceAddress(row.pattern)} look="break-all" />
                  <span className="text-xs text-on-surface-variant">
                    {row.policy === 'allow' ? 'Allow' : 'Block'} ·{' '}
                    {row.kind === 'host' ? 'Host' : 'Domain'}
                  </span>
                </Stack>
                <Button disabled={busy} onClick={() => save(row)}>
                  Remove
                </Button>
              </Surface>
            ))}
            <More pages={pages} label="Load more rules" />
          </>
        )}
      </Loaded>
    </Stack>
  )
}
