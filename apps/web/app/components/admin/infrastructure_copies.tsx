'use client'

import { useState } from 'react'
import { ask, ops } from '../../lib/asks'
import type { CopyPage, SiteCopy } from '../../lib/admin/infrastructure_placement'
import { useStore } from '../../lib/client/react'
import { Button, Select } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { OperatorPanel } from './infrastructure'

export function CopySummary({ copy, detail = false }: { copy: SiteCopy; detail?: boolean }) {
  const open = useStore(s => s.openAdmin)
  return (
    <Surface pad="md" radius="lg" gap="xs">
      <Row wrap gap="sm">
        <Covered what="value" as="h3" place="flex-1 min-w-0" look="font-medium wrap-anywhere">
          {copy.id}
        </Covered>
        {copy.draining && <span className="text-sm text-error">Draining</span>}
        {copy.dedicated && <span className="text-sm">Dedicated</span>}
        {!detail && <Button onClick={() => open('copies', copy.id)}>Details</Button>}
      </Row>
      {copy.older || !copy.started_at ? (
        <p className="text-sm">
          {copy.older ? 'Older copy. No placement support.' : 'Waiting for copy details.'}
        </p>
      ) : (
        <>
          <p className="text-sm wrap-anywhere">
            {copy.roles.join(', ')} · Version {copy.version} · {copy.sockets} sockets
          </p>
          <Covered what="value" as="p" look="text-sm wrap-anywhere">
            {copy.tags.join(', ') || 'No placement tags'}
          </Covered>
          {detail && (
            <>
              <p className="text-sm">
                Started {new Date(copy.started_at * 1000).toLocaleString()} · Database pool limit{' '}
                {copy.pool}
              </p>
              <p className="text-sm wrap-anywhere">
                API {copy.api_version} · Schema {copy.schema_version} · Last update{' '}
                {new Date(copy.updated_at * 1000).toLocaleString()}
              </p>
              <p className="text-sm wrap-anywhere">
                Placement level {copy.placement} · Group streams{' '}
                <Covered what="value">{copy.streams.join(', ') || 'None'}</Covered>
              </p>
              <p className="text-sm wrap-anywhere">
                Named file stores ·{' '}
                <Covered what="value">{copy.stores?.join(', ') || 'None reported'}</Covered>
              </p>
              <p className="text-sm wrap-anywhere">
                App engine labels ·{' '}
                <Covered what="value">{copy.app_labels?.join(', ') || 'None reported'}</Covered>
              </p>
            </>
          )}
        </>
      )}
    </Surface>
  )
}

export function CopyList({ data }: { data: CopyPage }) {
  const [role, setRole] = useState('')
  const roles = [...new Set(data.copies.flatMap(c => c.roles))].sort()
  const filter = roles.includes(role) ? role : ''
  const shown = data.copies.filter(c => !filter || c.roles.includes(filter))
  const exceeded = data.pool_limit !== null && data.pool_total > data.pool_limit
  return (
    <Stack gap="md">
      <Surface radius="lg" pad="md" gap="sm">
        <h3 className="font-medium">Database connection budget</h3>
        <p className="text-sm">
          {data.pool_total} configured{' '}
          {data.pool_limit === null ? '· Limit unknown' : 'of ' + data.pool_limit}
        </p>
        {exceeded && (
          <p role="alert" className="text-sm text-error">
            Over the database limit.
          </p>
        )}
        {data.clusters.map(c => (
          <p key={c.cluster} className="text-sm wrap-anywhere">
            <Covered what="value">{c.cluster || 'Untagged'}</Covered> · {c.copies}{' '}
            {c.copies === 1 ? 'copy' : 'copies'} · {c.connections} connections
          </p>
        ))}
      </Surface>
      <Select label="Role on this page" value={filter} onChange={e => setRole(e.target.value)}>
        <option value="">All roles</option>
        {roles.map(r => (
          <option key={r} value={r}>
            {r}
          </option>
        ))}
      </Select>
      {shown.map(c => (
        <CopySummary key={c.origin} copy={c} />
      ))}
      {!shown.length && <p className="text-sm">No matching copies on this page.</p>}
    </Stack>
  )
}

export function CopiesSection({ item }: { item: string | null }) {
  const [history, setHistory] = useState<string[]>([])
  const cursor = history.at(-1) ?? null
  if (item !== null)
    return (
      <OperatorPanel
        id="site_copies"
        title="Copy details"
        read={signal => ask.call(ops.get_copy, { path: { id: item }, signal })}
      >
        {copy => <CopySummary copy={copy} detail />}
      </OperatorPanel>
    )
  return (
    <OperatorPanel
      key={cursor}
      id="site_copies"
      title="Running copies"
      read={signal => ask.call(ops.list_copies, { query: { cursor }, signal })}
    >
      {data => {
        const next = data.cursor
        return (
          <Stack gap="md">
            <CopyList data={data} />
            <Row gap="sm" wrap>
              {history.length > 0 && (
                <Button onClick={() => setHistory(history.slice(0, -1))}>Previous</Button>
              )}
              {next && next !== cursor && (
                <Button onClick={() => setHistory([...history, next])}>Next copies</Button>
              )}
            </Row>
          </Stack>
        )
      }}
    </OperatorPanel>
  )
}
