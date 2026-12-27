'use client'

import { useState } from 'react'
import { sendTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { meshApi } from '../lib/mesh_api'
import { hasPerm, Perm } from '../lib/perm_bits'
import type { HostedServer } from '../lib/place/place'
import { serverAdminPerms } from '../lib/selectors'
import type { RChatState } from '../lib/store_types'
import { Button } from './controls'
import { Loaded, useAccountSource, useAction } from './loaded'
import { SettingRow, SettingSwitch } from './settings_fields'
import { useConfirmation } from './sso/use_confirmation'
import { Dialog, DialogActions, FieldError } from './ui'

const manager = (s: RChatState, name: string) =>
  !s.guest &&
  !!s.me?.servers.some(item => item.name === name) &&
  hasPerm(serverAdminPerms(s, name), Perm.ManageServer)

function Policy({ server }: { server: string }) {
  const account = useAccount()
  const current = useConfirmation()
  const [load, source] = useAccountSource(signal => meshApi.policy(server, signal), [server])
  const action = useAction()
  const [confirm, setConfirm] = useState(false)
  const cancel = () => {
    setConfirm(false)
    action.fail(null)
  }
  const apply = (enabled: boolean) =>
    action.run(async () => {
      if (!current() || !manager(account.store.getState(), server)) return
      const policy = await sendTo(
        account,
        meshApi.setPolicy(server, enabled, account.lifetime.sessionMark())
      )
      if (current()) {
        source.change(() => policy)
        cancel()
      }
    })
  return (
    <Loaded load={load} what="mesh access">
      {policy => (
        <>
          <SettingSwitch
            label="Mesh in this server"
            hint="Let members pair a Meshtastic node with text channels they can read."
            value={policy.enabled}
            disabled={action.busy}
            onChange={on => (on ? void apply(true) : setConfirm(true))}
          />
          {!confirm && <FieldError message={action.error} />}
          {confirm && (
            <Dialog
              title="Turn off mesh in this server?"
              onClose={() => {
                if (!action.busy) cancel()
              }}
              top
            >
              <p>
                This removes all mesh pairings for this server's channels. Members will need to pair
                again if you turn mesh back on.
              </p>
              <FieldError message={action.error} />
              <DialogActions onCancel={cancel} busy={action.busy} focus>
                <Button
                  variant="filled-danger"
                  busy={action.busy}
                  onClick={() => void apply(false)}
                >
                  Turn off mesh
                </Button>
              </DialogActions>
            </Dialog>
          )}
        </>
      )}
    </Loaded>
  )
}

export function MeshServerSetting({ place }: { place: HostedServer }) {
  const account = useAccount()
  const canEdit = useStore(s => manager(s, place.server))
  const [open, setOpen] = useState(false)
  if (account !== place.account || !canEdit) return null
  return open ? (
    <Policy server={place.server} />
  ) : (
    <SettingRow
      title="Mesh"
      end={<Button onClick={() => setOpen(true)}>Review mesh access</Button>}
    />
  )
}
