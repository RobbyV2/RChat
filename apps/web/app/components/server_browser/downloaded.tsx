'use client'

import { useMemo, useState } from 'react'
import { LayoutGrid } from 'lucide-react'
import { useStore } from '../../lib/client/react'
import type { Download } from '../../lib/offline/download'
import { serverCalled } from '../../lib/names'
import { downloadedServers } from '../../lib/server_browser/offline'
import { Button, ListRow } from '../controls'
import { Grid, Stack, Surface } from '../layout'
import { Name, NameInput } from '../name'
import { Covered } from '../covered'

export function DownloadedServers({ rows, open }: { rows: Download[]; open(row: Download): void }) {
  const [shown, show] = useState(false)
  const [query, search] = useState('')
  const streamer = useStore(s => s.streamer)
  const all = useMemo(() => downloadedServers(rows, ''), [rows])
  const results = useMemo(() => (query ? downloadedServers(rows, query) : all), [query, all, rows])
  if (streamer || !all.length) return null
  return (
    <Stack as="section" aria-label="Saved servers" gap="sm">
      <Button
        icon={LayoutGrid}
        aria-expanded={shown}
        place="self-start"
        onClick={() => show(!shown)}
      >
        {shown ? 'Hide saved servers' : 'Browse saved servers'}
      </Button>
      {shown && (
        <>
          <NameInput
            type="search"
            aria-label="Search saved servers and channels"
            placeholder="Search saved servers and channels"
            value={query}
            maxLength={240}
            onChange={e => search(e.target.value)}
          />
          {!results.length && <p role="status">No matching saved servers.</p>}
          <Grid cols="cards" gap="md">
            {results.map(({ name, channels }) => (
              <Surface key={name} as="section" pad="md" tone="low" gap="sm" border>
                <Name of={serverCalled(name)} fit="line" look="font-semibold" />
                {channels.map(row => (
                  <ListRow
                    key={row.scope}
                    label={<Covered what="channel">{row.label}</Covered>}
                    chevron
                    onClick={() => open(row)}
                  />
                ))}
              </Surface>
            ))}
          </Grid>
        </>
      )}
    </Stack>
  )
}
