'use client'

import { HardDrive, Download } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useAccountIdentities } from '../../lib/client/p2p_react'
import { useStore } from '../../lib/client/react'
import { fmtSize, plural } from '../../lib/bytes'
import { historyScopes, peerHistoryStatus, updatePeerHistory } from '../../lib/offline/peer_history'
import type { P2pApp } from '../../lib/p2p/app/runtime'
import type { KeptStatus } from '../../lib/p2p/kept'
import { policyOf } from '../../lib/policy'
import { Button, ListRow } from '../controls'
import { Dialog, FieldError, Masked } from '../ui'
import { Row, Stack } from '../layout'

export function PeerStorage() {
  const identities = useAccountIdentities()
  const [open, setOpen] = useState(false)
  const available = useStore(s => {
    const device = s.e2ee.device
    return (
      !!s.me &&
      !!s.instance &&
      s.settings.p2p &&
      !s.guest &&
      !s.streamer &&
      (device
        ? device.state === 'active' && device.shared === false
        : !s.instance.e2ee || !s.settings.e2ee)
    )
  })
  if (!available || !identities.length) return null
  return (
    <>
      <ListRow
        icon={HardDrive}
        label="P2P storage"
        description="Download and keep history from your P2P contacts"
        wrap
        onClick={() => setOpen(true)}
        chevron
      />
      {open && (
        <Dialog full title="P2P storage" onClose={() => setOpen(false)}>
          <Stack gap="md" look="wrap-anywhere">
            <p className="text-sm text-on-surface-variant">
              Keep messages on this device and request older history from online peers. Missing
              messages may be unavailable. Releasing a copy returns its messages to normal storage
              limits.
            </p>
            {identities.map(app => (
              <IdentityStorage key={app.localId} app={app} close={() => setOpen(false)} />
            ))}
            <Row gap="sm" justify="end">
              <Button onClick={() => setOpen(false)}>Close</Button>
            </Row>
          </Stack>
        </Dialog>
      )}
    </>
  )
}

function IdentityStorage({ app, close }: { app: P2pApp; close: () => void }) {
  const enabled = app.useP2p(s => s.enabled)
  const reader = app.useP2p(s => s.reader || s.elsewhere)
  const me = app.useP2p(s => s.me)
  const name = app.useP2p(s => s.name)
  if (!enabled || !me) return null
  return (
    <Stack gap="sm">
      <p className="text-sm font-medium text-on-surface">
        <Masked text={name || 'P2P identity'} own /> · {me.slice(0, 8)}
      </p>
      {reader ? (
        <p>Manage copies in the tab running this identity.</p>
      ) : (
        <IdentityCopies key={me} app={app} me={me} close={close} />
      )}
    </Stack>
  )
}

function IdentityCopies({ app, me, close }: { app: P2pApp; me: string; close: () => void }) {
  const rooms = app.useP2p(s => s.rooms)
  const contacts = app.useP2p(s => s.contacts)
  const servers = app.useP2p(s => s.servers)
  const blocked = useStore(s => policyOf(s)?.values.bulk === false)
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [stats, setStats] = useState<KeptStatus | null>(null)
  const scopes = historyScopes({ servers, rooms, contacts, me })
  const sets = new Map(stats?.sets.map(set => [set.id, set]))
  const ids = new Set(scopes.map(s => s.id))
  useEffect(() => {
    let live = true
    const reload = () =>
      void peerHistoryStatus(app).then(
        status => {
          if (live) setStats(status)
        },
        () => {
          if (live) setError('Could not read local storage for this identity.')
        }
      )
    // A history request may add many pages, while the room view also updates.
    const cancel = app.owner.time.after(300, reload)
    return () => {
      live = false
      cancel()
    }
  }, [app, rooms, servers, busy])
  async function run(id: string, action: 'keep' | 'release' | 'refresh') {
    if (busy) return
    setBusy(id)
    setError(null)
    try {
      await updatePeerHistory(app, id, action)
      setStats(await peerHistoryStatus(app))
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not update local history.')
    } finally {
      setBusy(null)
    }
  }
  return (
    <Stack gap="xs">
      <FieldError message={error} />
      {stats && (
        <p role="status" className="text-xs text-on-surface-variant tabular-nums">
          {plural(stats.count, 'event')} kept · {fmtSize(stats.bytes)} of {fmtSize(stats.keptBytes)}
          {(!stats.remaining || !stats.remainingBytes) && ' · Storage limit reached'}
        </p>
      )}
      {scopes.map(scope => {
        const kept = sets.get(scope.id)
        const label = scope.kind === 'dm' ? 'Direct message · ' + scope.name : scope.name
        return (
          <Stack gap="xs" key={scope.id}>
            <ListRow
              icon={Download}
              label={<Masked text={label} />}
              wrap
              description={
                busy === scope.id
                  ? 'Updating history…'
                  : kept
                    ? plural(kept.held, 'event') +
                      ' kept · ' +
                      fmtSize(kept.bytes) +
                      (scope.gap ? ' · Incomplete history' : '') +
                      ' · Request older messages'
                    : 'Keep for offline use'
              }
              disabled={!stats || !!busy || blocked}
              onClick={() => void run(scope.id, kept ? 'refresh' : 'keep')}
            />
            {(kept || scope.forum) && (
              <Row gap="xs" wrap>
                {kept && (
                  <Button disabled={!!busy} onClick={() => void run(scope.id, 'release')}>
                    Release copy
                  </Button>
                )}
                {scope.forum && (
                  <Button
                    disabled={!!busy}
                    onClick={() => {
                      if (!app.isCurrent() || !scope.channel) return
                      void app.p2pServer.open(scope.room, scope.channel).then(
                        opened => {
                          if (opened && app.isCurrent()) close()
                        },
                        () => setError('Could not open this forum.')
                      )
                    }}
                  >
                    Open forum
                  </Button>
                )}
              </Row>
            )}
          </Stack>
        )
      })}
      {stats?.sets
        .filter(s => !ids.has(s.id))
        .map(s => (
          <ListRow
            key={s.id}
            label="Unavailable conversation"
            description={fmtSize(s.bytes) + ' · Release copy'}
            wrap
            disabled={!!busy}
            onClick={() => void run(s.id, 'release')}
          />
        ))}
    </Stack>
  )
}
