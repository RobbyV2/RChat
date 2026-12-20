'use client'

import { useState } from 'react'
import type { AdminApplication } from '../../lib/api/gen'
import { adminRow, APPLICATION_CONTROLS } from '../../lib/admin_rows'
import { ask, asked, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { errorText } from '../../lib/store'
import { TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAction, useRefreshOn } from '../loaded'
import { SettingSwitch } from '../settings_fields'
import { PageGroups } from '../settings_page'
import { FieldError } from '../ui'
import { ConfigTrouble } from './config_state'
import { ControlRows } from './features'

export function ApplicationRow({
  app,
  changed,
}: {
  app: AdminApplication
  changed: (allowed: boolean) => void
}) {
  const account = useAccount()
  const action = useAction()
  const mark = (enabled: boolean) =>
    action.run(
      async () => {
        const path = { id: app.id }
        await sendTo(
          account,
          enabled
            ? ask.call(ops.admin_allow_admin_scope, { path })
            : ask.call(ops.admin_disallow_admin_scope, { path })
        )
        changed(enabled)
      },
      { text: errorText, guard: say => account.lifetime.inSession(say) }
    )
  return (
    <Surface tone="base" radius="lg" pad="md" gap="sm">
      <Stack gap="xs">
        <Row align="baseline" wrap gap="sm">
          <h3 className="min-w-0 flex-1 text-sm font-medium break-words">{app.name}</h3>
          {app.paused && <span className="text-sm text-error">Paused</span>}
          {app.verified && (
            <span className="text-sm text-on-surface-variant">Verified by this site</span>
          )}
        </Row>
        <p className="text-xs text-on-surface-variant">
          <code className="break-all">{app.id}</code> · {app.grants.toLocaleString()}{' '}
          {app.grants === 1 ? 'active grant' : 'active grants'}
        </p>
      </Stack>
      <SettingSwitch
        label="May ask for site administration"
        hint="Only for a tool this site runs or trusts. Turning this off removes the permission from existing grants."
        value={app.may_ask_admin}
        disabled={action.busy}
        onChange={enabled => void mark(enabled)}
      />
      <FieldError message={action.error} />
    </Surface>
  )
}

function RegisteredApplications() {
  const [q, setQuery] = useState('')
  const [load, source] = useAccountPages(
    after =>
      asked(ask.call(ops.admin_list_applications, { query: { q, after } }), items => ({
        items,
        next: items.length === 50 ? items[49].id : null,
      })),
    (app: AdminApplication) => app.id,
    [q],
    { delayMs: 300 }
  )
  useRefreshOn(source, { front: true })
  return (
    <Stack gap="md">
      <TextField
        type="search"
        label="Search by application name or client ID"
        value={q}
        onChange={e => setQuery(e.target.value)}
      />
      <Loaded
        load={load}
        what="applications"
        empty={q ? 'No matching applications.' : 'No applications registered.'}
      >
        {pages => (
          <Stack gap="sm">
            {pages.items.map(app => (
              <ApplicationRow
                key={app.id}
                app={app}
                changed={allowed =>
                  source.change(items =>
                    items.map(row => (row.id === app.id ? { ...row, may_ask_admin: allowed } : row))
                  )
                }
              />
            ))}
            <More pages={pages} />
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}

export function ApplicationsSection() {
  return (
    <Stack gap="xl">
      <ConfigTrouble />
      <PageGroups
        groups={[
          { label: 'Registered applications', body: <RegisteredApplications /> },
          ...APPLICATION_CONTROLS.map(key => {
            const row = adminRow(key)
            return row && { label: row.label, body: <ControlRows row={row} /> }
          }),
        ]}
      />
    </Stack>
  )
}
