'use client'

import { SecurityGroup } from './group'
import { useState } from 'react'
import { openActionMenu } from '../../../lib/actions/menu'
import type { TrustedDevice } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { rememberedDevice } from '../../../lib/identity/sign_in'
import { errorText } from '../../../lib/slices/ctx'
import { Button } from '../../controls'
import { longPress } from '../../context_menu'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource } from '../../loaded'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog, FieldError, Masked } from '../../ui'

const date = (secs: number) => new Date(secs * 1000).toLocaleDateString()

export function RememberedDevices() {
  const account = useAccount()
  const current = useConfirmation()
  const username = useStore(s => s.me?.username)
  const forgetOnOpen = useStore(
    s => s.activeDialog?.kind === 'settings' && s.activeDialog.focus === 'forget_devices'
  )
  const [load, source] = useAccountSource(() => ask.call(ops.trusted_devices_list, {}), [])
  const [chosen, choose] = useState<TrustedDevice | 'all' | null>(forgetOnOpen ? 'all' : null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const select = (target: TrustedDevice | 'all' | null) => {
    setError(null)
    choose(target)
  }
  const forget = async () => {
    if (!chosen || busy || !username || !current()) return
    setBusy(true)
    const device = rememberedDevice(account.conn, username)
    try {
      if (chosen === 'all') {
        await sendTo(account, ask.call(ops.forget_every, {}))
        device.forget()
      } else {
        await sendTo(account, ask.call(ops.forget_one, { path: { id: chosen.id } }))
      }
      if (current()) {
        source.change(list => (chosen === 'all' ? [] : list.filter(d => d.id !== chosen.id)))
        source.refresh()
        select(null)
      }
    } catch (e) {
      if (current()) setError(errorText(e))
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <SecurityGroup title="Devices that skip the code">
      <Loaded load={load} what="remembered devices">
        {devices =>
          !devices.length ? (
            <p className="text-sm text-on-surface-variant">No remembered devices.</p>
          ) : (
            <>
              <Stack as="ul" gap="sm">
                {devices.map(device => (
                  <Surface
                    as="li"
                    key={device.id}
                    pad="md"
                    gap="xs"
                    radius="lg"
                    tone="low"
                    {...longPress((x, y) => {
                      if (current())
                        openActionMenu(
                          x,
                          y,
                          {
                            kind: 'remembered_device',
                            now: current,
                            forget: () => select(device),
                            forgetAll: () => select('all'),
                          },
                          undefined,
                          account
                        )
                    })}
                  >
                    <Row gap="sm" wrap justify="between">
                      <strong className="min-w-0 break-words">
                        <Masked text={device.label || 'Remembered device'} />
                      </strong>
                      <Button onClick={() => select(device)}>Forget</Button>
                    </Row>
                    <p className="text-sm text-on-surface-variant">
                      Added {date(device.created_at)}
                      {device.last_used_at && ' · Last used ' + date(device.last_used_at)} · Expires{' '}
                      {date(device.expires_at)}
                    </p>
                  </Surface>
                ))}
              </Stack>
              <Button place="self-start" onClick={() => select('all')}>
                Forget all devices
              </Button>
              {chosen && (
                <Dialog
                  title={chosen === 'all' ? 'Forget all devices?' : 'Forget this device?'}
                  compact
                  layer="confirm"
                  onClose={() => {
                    if (!busy) select(null)
                  }}
                >
                  <Stack gap="md">
                    <p>
                      These devices will need a code next time they sign in. Current sessions stay
                      signed in.
                    </p>
                    <FieldError message={error} />
                    <Row gap="sm" wrap justify="end">
                      <Button disabled={busy} onClick={() => select(null)}>
                        Cancel
                      </Button>
                      <Button variant="filled" busy={busy} onClick={() => void forget()}>
                        Forget
                      </Button>
                    </Row>
                  </Stack>
                </Dialog>
              )}
            </>
          )
        }
      </Loaded>
    </SecurityGroup>
  )
}
