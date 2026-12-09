'use client'
import { useState } from 'react'
import { ask, sendTo } from '../../lib/asks'
import type { AdminPublication } from '../../lib/api/gen'
import { useAccount } from '../../lib/client/react'
import { roomName } from '../../lib/names'
import { errorText } from '../../lib/store'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource } from '../loaded'
import { Name } from '../name'
import { PageRow, type PageGroupOf } from '../settings_page'
import { ops } from '../../lib/api/gen'

const open = (p: AdminPublication) =>
  [p.read && 'Visitors read', p.chat && 'Guest chat', p.voice && 'Guest voice'].filter(Boolean)

// The P2P servers published on this site through its bridge: names and what visitors may do,
// never what the servers hold. Each look and each removal is written to the audit log.
function Publications() {
  const account = useAccount()
  const [more, setMore] = useState<AdminPublication[]>([])
  const [next, setNext] = useState<string | null | undefined>(undefined)
  const [gone, setGone] = useState<string[]>([])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [load, source] = useAccountSource(() => ask.call(ops.admin_list_publications, { query: { cursor: null } }), [])
  const run = (work: () => Promise<void>) => {
    if (busy) return
    setBusy(true)
    setError('')
    void work()
      .catch((e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(false))
  }
  return (
    <Loaded load={load} what="the published servers">
      {first => {
        const rows = [...first.items, ...more].filter(p => !gone.includes(p.id))
        const cursor = next === undefined ? first.next : next
        return (
          <Stack gap="sm">
            {!rows.length && (
              <p className="text-sm text-on-surface-variant">No P2P server is published here.</p>
            )}
            {rows.map(p => (
              <Surface key={p.id} tone="plain" radius="none" border="top" pad="sm">
                <Row gap="sm" wrap>
                  <div className="min-w-0 grow basis-48">
                    <Name as="p" of={roomName(p.name)} look="truncate text-sm" />
                    <p className="text-xs text-on-surface-variant">
                      {open(p).join(', ') || 'Nothing open to visitors'}. Published{' '}
                      {new Date(p.created_at * 1000).toLocaleDateString()}.
                    </p>
                  </div>
                  <Button
                    variant="danger"
                    disabled={busy}
                    onClick={() =>
                      run(async () => {
                        await sendTo(account, ask.call(ops.admin_remove_publication, { path: { id: p.id } }))
                        setGone(ids => [...ids, p.id])
                      })
                    }
                  >
                    Remove
                  </Button>
                </Row>
              </Surface>
            ))}
            {cursor && (
              <Button
                place="self-start"
                disabled={busy}
                onClick={() =>
                  run(async () => {
                    const page = await sendTo(account, ask.call(ops.admin_list_publications, { query: { cursor } }))
                    setMore(had => [...had, ...page.items])
                    setNext(page.next)
                  })
                }
              >
                Show more
              </Button>
            )}
            {error && (
              <p role="alert" className="text-sm text-error">
                {error}
              </p>
            )}
            <Button place="self-start" disabled={busy} onClick={() => source.refresh()}>
              Refresh
            </Button>
          </Stack>
        )
      }}
    </Loaded>
  )
}

function PublishedServers() {
  const [shown, setShown] = useState(false)
  return (
    <PageRow id="published_p2p">
      {shown ? (
        <Publications />
      ) : (
        <Stack gap="sm" align="start">
          <p className="text-sm text-on-surface-variant">
            P2P servers that members published here through the bridge. Looking at the list is
            written to the audit log.
          </p>
          <Button onClick={() => setShown(true)}>Show the list</Button>
        </Stack>
      )}
    </PageRow>
  )
}

export const PUBLISHED_SERVERS: PageGroupOf = {
  label: 'Published P2P servers',
  body: <PublishedServers />,
}
