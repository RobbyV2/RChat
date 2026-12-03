'use client'

import { useEffect, useState } from 'react'
import {
  CONSENT_TITLE,
  consent,
  decline,
  roomRunOf,
  runsHere,
  setAutomation,
  setRunsHere,
  type DeviceRuns,
} from '../../lib/automation_device'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { labelWith, p2pName } from '../../lib/names'
import { ROLES } from '../../lib/p2p/acl/rules'
import type { ServerView } from '../../lib/p2p/server'
import type { Runnable } from '../../lib/p2p/server/runner'
import { ownsP2pServer } from '../../lib/p2p/server/types'
import { P } from '../../lib/p2p/state'
import { Button, SwitchRow } from '../controls'
import { Row, Stack } from '../layout'
import { Name, useNameLabels } from '../name'
import { SettingNotes, SettingSwitch } from '../settings_fields'
import { Dialog } from '../ui'

// "Run automations on this device" of a P2P server: whether this device carries out the
// server's automations, whose it agreed to run, and which it leaves to other devices.

const can = (v: ServerView, bits: number) => v.me === 'join' && (v.perms & bits) !== 0

// Whether this identity may run a server's automations at all: an owner or a member who gives
// roles.
export const runsAutomations = (v: ServerView, me: string | null) =>
  v.me === 'join' && (ownsP2pServer(v, me) || can(v, ROLES))

const RUN_LINE =
  'Automations of this server give roles from this device, within your rights and the rights of whoever saved them.'

export function AutomationDeviceSetting({ v }: { v: ServerView }) {
  const { p2pServer, memberName } = useP2pApp()!
  const me = useP2p(s => s.me)
  const say = useNameLabels()
  const [runs, setRuns] = useState<DeviceRuns>(() => p2pServer.automationRuns())
  const [rows, setRows] = useState<Runnable[] | null>(null)
  useEffect(() => {
    let live = true
    void p2pServer.runnables(v.id).then(
      r => live && setRows(r),
      () => live && setRows([])
    )
    return () => {
      live = false
    }
  }, [p2pServer, v.id])
  const save = (next: DeviceRuns) => {
    p2pServer.setAutomationRuns(next)
    setRuns(next)
  }
  const manages = ownsP2pServer(v, me) || can(v, P.ManageServer | ROLES)
  const on = runsHere(runs, v.id, manages)
  const mine = roomRunOf(runs, v.id)
  const authors = [...new Set((rows ?? []).map(r => r.author))]
  const nameOf = (ik: string) => p2pName(memberName(v.id, ik), ik === me)
  return (
    <Stack gap="sm" data-automation-device>
      <SettingSwitch
        label="Run automations on this device"
        hint={RUN_LINE}
        value={on}
        onChange={x => save(setRunsHere(runs, v.id, x))}
      />
      {on && rows !== null && (
        <SettingNotes>
          {rows.length === 0 ? (
            <p className="text-xs text-on-surface-variant">This server has no automations yet.</p>
          ) : (
            <>
              <p className="text-sm">Saved by</p>
              <Stack as="ul" gap="xs">
                {authors.map(ik => (
                  <Row as="li" key={ik} gap="sm" align="center" data-automation-author>
                    <Name of={nameOf(ik)} look="min-w-0 flex-1 truncate text-sm" />
                    {ik === me ? (
                      <p className="text-xs text-on-surface-variant">Yours</p>
                    ) : mine.authors.includes(ik) ? (
                      <Button onClick={() => save(decline(runs, v.id, ik))}>Stop running</Button>
                    ) : (
                      <Button onClick={() => save(consent(runs, v.id, ik))}>Run theirs</Button>
                    )}
                  </Row>
                ))}
              </Stack>
              <p className="text-sm">Automations</p>
              <Stack gap="2xs">
                {rows.map(r => (
                  <SwitchRow
                    key={r.id}
                    data-automation-row
                    checked={!mine.off.includes(r.id)}
                    label={say.covered(r.name, 'An automation')}
                    hint={labelWith`Saved by ${say(nameOf(r.author))}`}
                    onClick={() => save(setAutomation(runs, v.id, r.id, mine.off.includes(r.id)))}
                  />
                ))}
              </Stack>
            </>
          )}
        </SettingNotes>
      )}
    </Stack>
  )
}

// The setting by itself, from the server's menu.
export function AutomationDeviceDialog({ room }: { room: string }) {
  const { p2p } = useP2pApp()!
  const v = useP2p(s => s.servers[room])
  if (!v) return null
  return (
    <Dialog title="Run automations on this device" onClose={p2p.closeDialog} compact>
      <Stack gap="xl">
        <AutomationDeviceSetting v={v} />
        <Row gap="sm" justify="end">
          <Button variant="filled" size="md" onClick={p2p.closeDialog}>
            Done
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

// Asked the first time this device would run automations saved by each of `authors`.
export function AutomationConsentDialog({ room, authors }: { room: string; authors: string[] }) {
  const { p2p, p2pServer, memberName } = useP2pApp()!
  const me = useP2p(s => s.me)
  const answer = (yes: boolean) => {
    let runs = p2pServer.automationRuns()
    for (const ik of authors) runs = yes ? consent(runs, room, ik) : decline(runs, room, ik)
    p2pServer.setAutomationRuns(runs)
    p2p.closeDialog()
  }
  return (
    <Dialog title={CONSENT_TITLE} onClose={() => answer(false)} compact>
      <Stack gap="xl" data-automation-consent>
        <Stack gap="sm">
          {authors.map(ik => {
            const name = p2pName(memberName(room, ik), ik === me)
            return (
              <p key={ik} className="text-sm">
                Run automations saved by <Name of={name} /> on this device? They can give roles
                below <Name of={name} />
                &apos;s and yours.
              </p>
            )
          })}
          <p className="text-xs text-on-surface-variant">
            You can change this in the server&apos;s settings.
          </p>
        </Stack>
        <Row gap="sm" justify="end">
          <Button onClick={() => answer(false)}>Not now</Button>
          <Button variant="filled" size="md" onClick={() => answer(true)}>
            Run them
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
