'use client'
import { SecurityGroup } from '../settings/security/group'
import { AppWindow, MoreHorizontal } from 'lucide-react'
import type { Device } from '../../lib/api/gen'
import { openActionMenu } from '../../lib/actions/menu'
import { useAccount, useStore } from '../../lib/client/react'
import { applicationOf, deviceFingerprint } from '../../lib/e2ee/devices'
import { handleName } from '../../lib/names'
import { Name } from '../name'
import { errorText } from '../../lib/slices/ctx'
import { Button, IconButton, SwitchRow } from '../controls'
import { DeviceRows } from '../device_list'
import { Row } from '../layout'
import { Masked } from '../ui'
import { BackupStatus } from './backup'

const day = (secs: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(secs * 1000)

const REASONS: Record<string, string> = {
  signout: 'signed out',
  lost: 'lost',
  retired: 'retired',
  idle: 'unused',
  deleted: 'account deleted',
  replaced: 'replaced',
}

export function DeviceName({ device }: { device: Device }) {
  const app = applicationOf(device)
  if (!app) return <Masked text={device.label ?? 'Unnamed device'} />
  return (
    <span data-e2ee-application="">
      <AppWindow size={14} aria-hidden className="inline-block align-text-bottom" />{' '}
      <bdi>
        <Masked text={app.name} />
      </bdi>
      , an application of <Name of={handleName(device.username)} />
    </span>
  )
}

export const markOf = (d: Device) =>
  d.state === 'pending'
    ? 'Unapproved'
    : d.state === 'revoked'
      ? `Revoked${d.revoked_reason ? ` (${REASONS[d.revoked_reason] ?? d.revoked_reason})` : ''}`
      : undefined

export const metaOf = (d: Device) =>
  [
    deviceFingerprint(d.signature_pub),
    `added ${day(d.created_at)}`,
    ...(d.approved_at ? [`approved ${day(d.approved_at)}`] : []),
  ].join(' · ')

// This account's encryption devices, their names and states, and what the account's key allows:
// a new key, and whether only approved devices can read.
export function EncryptionSection() {
  const acct = useAccount()
  const on = useStore(s => s.settings.e2ee === true)
  const own = useStore(s => s.e2ee.own)
  const mine = useStore(s => s.e2ee.device)
  const approvedOnly = useStore(s => s.e2ee.approvedOnly)
  const holdsKey = useStore(s => s.e2ee.holdsKey)
  const setup = useStore(s => s.e2ee.setup)
  const openE2ee = useStore(s => s.e2eeDialog)
  const setError = useStore(s => s.setError)
  const switchOnly = useStore(s => s.e2eeApprovedOnly)
  const verifiedOnly = useStore(s => s.e2ee.prefs.verifiedOnly)
  const setVerifiedOnly = useStore(s => s.e2eeVerifiedOnly)
  const requireCalls = useStore(s => s.e2ee.prefs.requireEncryptedCalls)
  const setRequireCalls = useStore(s => s.e2eeRequireEncryptedCalls)
  const localSearch = useStore(s => s.e2ee.prefs.search)
  const setLocalSearch = useStore(s => s.e2eeLocalSearch)
  const notifyText = useStore(s => s.e2ee.prefs.notifyText)
  const setNotifyText = useStore(s => s.e2eeNotifyText)
  if (!on) return null
  const shown = own.filter(d => d.kind === 'device')
  const menu = (d: Device) => (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      {
        kind: 'e2ee_device',
        id: d.id,
        label: applicationOf(d)?.name ?? d.label,
        pending: d.state === 'pending',
        revoked: d.state === 'revoked',
      },
      {},
      acct
    )
  return (
    <SecurityGroup title="Encryption devices" data-e2ee-devices>
      {!mine ? (
        <Row gap="md" wrap>
          <p className="text-sm text-on-surface-variant">
            {setup === 'working'
              ? 'Setting up encryption on this device'
              : 'Encryption isn’t set up on this device.'}
          </p>
          {setup === 'needs_key' && (
            <Button onClick={() => openE2ee({ kind: 'setup' })}>Set up</Button>
          )}
        </Row>
      ) : (
        <>
          <DeviceRows
            rows={shown.map(d => ({
              key: d.id,
              label: <DeviceName device={d} />,
              mine: d.id === mine.id,
              meta: metaOf(d),
              mark: markOf(d),
              data: { 'data-e2ee-device': d.state },
              ...(d.state === 'revoked'
                ? {}
                : {
                    menu: menu(d),
                    action: (
                      <IconButton
                        icon={MoreHorizontal}
                        label="Device actions"
                        onClick={e => {
                          const r = e.currentTarget.getBoundingClientRect()
                          menu(d)(r.left, r.bottom)
                        }}
                      />
                    ),
                  }),
            }))}
          />
          {mine.state === 'active' && holdsKey && (
            <SwitchRow
              checked={approvedOnly}
              label="Only approved devices can read"
              hint="New devices wait for approval before they get any messages."
              hintId="e2ee-approved-only"
              onClick={() => void switchOnly(!approvedOnly).catch(e => setError(errorText(e)))}
            />
          )}
          <SwitchRow
            checked={verifiedOnly}
            label="Send only to verified devices"
            hint="Messages wait while someone in the conversation isn't verified, or has a device that isn't approved or that you blocked."
            hintId="e2ee-verified-only"
            onClick={() => setVerifiedOnly(!verifiedOnly)}
          />
          <SwitchRow
            checked={requireCalls}
            label="Require encrypted calls"
            hint="In DMs, a call that switches to plain can only be left."
            hintId="e2ee-require-calls"
            onClick={() => setRequireCalls(!requireCalls)}
          />
          <SwitchRow
            checked={localSearch}
            label="Search encrypted messages"
            hint="Messages you open join this device's search, in memory only. The server never searches them."
            hintId="e2ee-local-search"
            onClick={() => setLocalSearch(!localSearch)}
          />
          <SwitchRow
            checked={notifyText}
            label="Show message text in notifications"
            hint="Notifications of encrypted messages show what they say. Off, they only say one came."
            hintId="e2ee-notify-text"
            onClick={() => setNotifyText(!notifyText)}
          />
          <BackupStatus />
          <Row gap="sm" wrap>
            <Button onClick={() => openE2ee({ kind: 'new_key' })}>Make a new encryption key</Button>
          </Row>
          {mine.state === 'active' && (
            <Row gap="sm" wrap data-e2ee-keys-file>
              <Button onClick={() => openE2ee({ kind: 'export_keys' })}>Export keys</Button>
              <Button onClick={() => openE2ee({ kind: 'import_keys' })}>Import keys</Button>
              <Button onClick={() => openE2ee({ kind: 'forget_keys' })}>Forget old keys</Button>
            </Row>
          )}
        </>
      )}
    </SecurityGroup>
  )
}
