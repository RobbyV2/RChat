'use client'

import { useEffect, useState } from 'react'
import { useAccount } from '../../lib/client/react'
import { openActionMenu } from '../../lib/actions/menu'
import { renewToken } from '../../lib/actions/trust'
import { ctxFor } from '../../lib/actions/ctx'
import { solverDevice, type SolverDevice } from '../../lib/trust/device'
import type { PuzzleSpeed } from '../../lib/trust/pick'
import { ASK_AFTER, SPEED_LABELS, lastCheckLine, solverLine, tokenLine } from '../../lib/trust/view'
import { Name } from '../name'
import { instanceAddress } from '../../lib/names'
import { longPress } from '../context_menu'
import { Button } from '../controls'
import { Choice, SettingNotes, SettingRow, SettingSwitch } from '../settings_fields'
import { PageHeading, PageRow } from '../settings_page'
import { useNow } from '../timeout_dialog'

const SPEEDS: readonly { value: PuzzleSpeed; label: string }[] = (
  ['all-but-one', 'half', 'one'] as const
).map(value => ({ value, label: SPEED_LABELS[value] }))

// Settings > General > This device: how many cores a check uses, renewing ahead, and what the
// last check measured. The same for every account on this device.
export function DeviceCheckSettings() {
  const [device, setDevice] = useState<SolverDevice>(() => solverDevice.read())
  const change = (next: SolverDevice) => {
    solverDevice.write(next)
    setDevice(solverDevice.read())
  }
  const last = lastCheckLine(device.lastMs)
  const solver = solverLine(device.path)
  return (
    <section>
      <PageHeading>This device</PageHeading>
      <PageRow id="user_trust_device">
        <Choice
          label="Puzzle speed"
          value={device.speed}
          options={SPEEDS}
          onChange={speed => change({ ...device, speed })}
        />
        <SettingSwitch
          label="Get new tokens before they run out"
          value={device.renewAhead}
          onChange={renewAhead => change({ ...device, renewAhead })}
        />
        {(last || solver) && (
          <SettingNotes gap="2xs">
            {last && <p className="text-xs text-on-surface-variant">{last}</p>}
            {solver && <p className="text-xs text-on-surface-variant">{solver}</p>}
          </SettingNotes>
        )}
      </PageRow>
    </section>
  )
}

// Settings > Profile: this account's proof of work on its instance, with Renew now. Right-click
// or long-press: Renew now, Copy status.
export function AccountTrustRow() {
  const account = useAccount()
  const trust = account.conn.trust
  const [, setChanged] = useState(0)
  useEffect(() => trust.state.subscribe(() => setChanged(n => n + 1)), [trust])
  useNow(true, 60_000)
  const [busy, setBusy] = useState(false)
  const view = trust.view()
  const menu = (x: number, y: number) => openActionMenu(x, y, { kind: 'trust', where: 'account' })
  return (
    <PageRow id="user_trust">
      <div {...longPress(menu)}>
        <SettingRow
          title="Proof of work"
          line={
            <>
              <Name of={instanceAddress(account.conn.host)} />
              {ASK_AFTER}
            </>
          }
          end={
            view.wanted && (
              <Button
                busy={busy}
                onClick={async () => {
                  setBusy(true)
                  const st = account.store.getState()
                  await renewToken(ctxFor(st, { kind: 'trust', where: 'account' }, 'menu', account))
                  setBusy(false)
                }}
              >
                Renew now
              </Button>
            )
          }
          notes={<p className="text-xs text-on-surface-variant">{tokenLine(view)}</p>}
        />
      </div>
    </PageRow>
  )
}
