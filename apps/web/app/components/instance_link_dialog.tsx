'use client'

import { lazy, Suspense, useState, useSyncExternalStore } from 'react'
import { AccountProvider, useStore } from '../lib/client/react'
import { client } from '../lib/client/client'
import type { InstanceLinkDialog } from '../lib/client/instance_links'
import { AddInstanceFlow } from './add_instance'
import { Button, CheckRow, Select } from './controls'
import { Name, useNameLabels } from './name'
import { accountLabel, instanceAddress, labelWith } from '../lib/names'
import { Row, Stack } from './layout'
import { Dialog, DialogActions } from './ui'

const GuestLink = lazy(() => import('./profile_posts/guest_link'))

function Choose({ dialog, close }: { dialog: InstanceLinkDialog; close: () => void }) {
  const label = useNameLabels()
  const [user, setUser] = useState(dialog.selected ?? '')
  const [remember, setRemember] = useState(false)
  const host = new URL(dialog.target.origin).host
  return (
    <Dialog title="Choose an account" compact onClose={close}>
      <Stack gap="lg">
        <Stack as="label" gap="sm">
          Open this link as
          <Select autoFocus value={user} named="outside" onChange={e => setUser(e.target.value)}>
            {dialog.users.map((name, index) => (
              <option key={name} value={name}>
                {label.line(
                  labelWith`Account ${index + 1}`,
                  () => labelWith`${label(accountLabel(name))} · ${label(instanceAddress(host))}`
                )}
              </option>
            ))}
          </Select>
        </Stack>
        <CheckRow
          checked={remember}
          onChange={setRemember}
          label={label.line(
            'Remember my account for matching links',
            () => labelWith`Always use this account for links to ${label(instanceAddress(host))}`
          )}
        />
        <DialogActions onCancel={close} size="md">
          <Button variant="filled" size="md" onClick={() => dialog.accept(user, remember)}>
            Open
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}
function OpenLink({ dialog, close }: { dialog: InstanceLinkDialog; close: () => void }) {
  const [login, signIn] = useState(false)
  if (dialog.publicView && !login)
    return (
      <Dialog
        key="public"
        full
        size="lg"
        title={dialog.publicView.id ? 'Profile post' : 'Profile'}
        onClose={close}
      >
        <Stack gap="lg">
          <Row gap="sm" justify="between" wrap>
            <Name
              of={instanceAddress(new URL(dialog.target.origin).host)}
              look="text-sm wrap-anywhere text-on-surface-variant"
            />
            <Button size="md" variant="tonal" onClick={() => signIn(true)}>
              Sign in to RChat
            </Button>
          </Row>
          <Suspense fallback={<p role="status">Opening link…</p>}>
            <GuestLink origin={dialog.target.origin} view={dialog.publicView} />
          </Suspense>
        </Stack>
      </Dialog>
    )
  return (
    <Dialog full title="Open instance link" onClose={close}>
      <AddInstanceFlow
        key={dialog.target.origin}
        initialOrigin={dialog.target.origin}
        providerBack={dialog.target.path}
        initialUsername={dialog.username}
        linkTarget
        onDone={a => dialog.accept(a)}
        onCancel={close}
      />
    </Dialog>
  )
}
function Present() {
  const dialog = useStore(s => s.activeDialog)
  const close = useStore(s => s.closeDialog)
  if (dialog?.kind !== 'instance_link') return null
  if (dialog.selected)
    return (
      <Choose
        key={JSON.stringify([dialog.target, dialog.selected, dialog.users])}
        dialog={dialog}
        close={close}
      />
    )
  return <OpenLink key={JSON.stringify(dialog.target)} dialog={dialog} close={close} />
}
export default function InstanceLinkPresenter() {
  const owner = useSyncExternalStore(
    client.subscribe,
    () => (client.live().length ? client.shown() : null),
    () => null
  )
  if (!owner) return null
  return (
    <AccountProvider session={owner}>
      <Present key={owner.renderKey} />
    </AccountProvider>
  )
}
