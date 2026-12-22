'use client'

import { HardDrive, Download } from 'lucide-react'
import { useState } from 'react'
import { useAccountIdentities } from '../../lib/client/p2p_react'
import { fmtSize, plural } from '../../lib/bytes'
import { Button, ListRow } from '../controls'
import { Dialog, FieldError } from '../ui'
import { Row, Stack } from '../layout'

/**
 * P2P history and storage controls. This intentionally has no props so it can
 * be mounted from account settings while the currently viewed identity changes.
 * Every action is scoped to the identity that owns the selected room.
 */
export function PeerStorage() {
  const identities = useAccountIdentities()
  const [open, setOpen] = useState(false)
  if (!identities.length) return null
  return (
    <>
      <ListRow
        icon={HardDrive}
        label="P2P storage"
        description="Download and keep history from your P2P contacts"
        onClick={() => setOpen(true)}
        chevron
      />
      {open && <PeerStorageDialog identities={identities} onClose={() => setOpen(false)} />}
    </>
  )
}

function PeerStorageDialog({
  identities,
  onClose,
}: {
  identities: ReturnType<typeof useAccountIdentities>
  onClose(): void
}) {
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  async function run(key: string, action: () => Promise<unknown> | unknown) {
    if (busy) return
    setBusy(key)
    setError(null)
    try {
      await action()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not start the history download.')
    } finally {
      setBusy(null)
    }
  }
  return (
    <Dialog full title="P2P storage" onClose={onClose}>
      <Stack gap="md">
        <p className="text-sm text-on-surface-variant">
          Downloaded messages stay on this device. Older contacts may provide history more slowly. A
          room or channel can be started independently.
        </p>
        <FieldError message={error} />
        {identities.map(identity => {
          const state = identity.useP2p.getState()
          const rows = Object.values(state.rooms)
          const servers = Object.values(state.servers)
          return (
            <Stack key={identity.localId} gap="sm">
              <p className="text-sm font-medium text-on-surface">{state.name || 'P2P identity'}</p>
              {servers.map(server => (
                <Stack key={server.id} gap="xs">
                  <HistoryRow
                    label={server.name || 'P2P server'}
                    description={`${plural(server.seq, 'message')} · history stored on this device`}
                    disabled={busy !== null}
                    busy={busy === `server:${server.id}`}
                    onClick={() =>
                      void run(`server:${server.id}`, async () => {
                        const channel = server.channels.find(c => c.kind === 'text')?.id ?? null
                        await identity.p2pServer.open(server.id, channel)
                        identity.p2pServer.loadOlderHistory(server.id)
                      })
                    }
                  />
                  {server.channels.map(channel => (
                    <HistoryRow
                      key={`${server.id}/${channel.id}`}
                      label={`#${channel.name}`}
                      description="Download older channel history"
                      disabled={busy !== null}
                      busy={busy === `channel:${server.id}/${channel.id}`}
                      onClick={() =>
                        void run(`channel:${server.id}/${channel.id}`, async () => {
                          await identity.p2pServer.open(server.id, channel.id)
                          identity.p2pServer.loadOlderHistory(server.id)
                        })
                      }
                    />
                  ))}
                </Stack>
              ))}
              {rows.map(room => (
                <HistoryRow
                  key={room.id}
                  label={room.peer ? `Direct message · ${room.peer.slice(0, 8)}` : 'Direct message'}
                  description={`${plural(room.count, 'message')} · ${fmtSize(room.bytes)}`}
                  disabled={busy !== null}
                  busy={busy === `dm:${room.id}`}
                  onClick={() =>
                    void run(`dm:${room.id}`, async () => {
                      await identity.p2pDm.openDm(room.peer, 'dms')
                      identity.p2pDm.loadOlderHistory()
                    })
                  }
                />
              ))}
            </Stack>
          )
        })}
        <Row gap="sm" justify="end">
          <Button onClick={onClose}>Close</Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

function HistoryRow({
  label,
  description,
  onClick,
  disabled,
  busy,
}: {
  label: string
  description: string
  onClick(): void
  disabled?: boolean
  busy?: boolean
}) {
  return (
    <ListRow
      icon={Download}
      label={label}
      description={busy ? 'Downloading older history…' : description}
      disabled={disabled}
      onClick={onClick}
    />
  )
}
