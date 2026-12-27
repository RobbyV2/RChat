'use client'

import { useState } from 'react'
import { MonitorSmartphone } from 'lucide-react'
import { openActionMenu } from '../lib/actions/menu'
import { sessionPage, signOutSessions, type SignedInDevice } from '../lib/account_sessions'
import { sendTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { tooltipText } from '../lib/controls'
import { formatStamp, fullTime } from '../lib/timestamps'
import { Button, CheckRow } from './controls'
import { Covered } from './covered'
import { longPress } from './context_menu'
import { Row, Stack, Surface } from './layout'
import { Loaded, More, useAccountPages } from './loaded'
import { ApproveDeviceButton } from './oauth/device'
import { SecurityGroup } from './settings/security/group'
import { PeerSessionDevices } from './p2p/session_devices'
import { ReAuthPrompt } from './backup_phrase/reauth_prompt'
import { EncryptionSection } from './e2ee/e2ee_settings'
import { SignInLinks } from './sso/sign_in_methods'
import { useConfirmation } from './sso/use_confirmation'
import { useLiveNow } from './timestamp'
import { Dialog, Masked } from './ui'

function SessionTime({ seconds }: { seconds: number }) {
  const ms = seconds * 1000
  const now = useLiveNow(ms)
  return (
    <time dateTime={new Date(ms).toISOString()} {...tooltipText(fullTime(ms))}>
      {formatStamp(ms, 'R', now)}
    </time>
  )
}

function signInMethod(session: SignedInDevice) {
  switch (session.method) {
    case 'password':
      return 'Password'
    case 'sso':
      return session.provider ? <Masked text={session.provider} /> : 'Single sign-on'
    case 'backup_phrase':
      return 'Backup phrase'
    case 'device':
      return 'Approved on another device'
    case 'handoff':
      return 'Approved on another domain of this site'
    case 'device_move':
      return 'Moved from another device'
    case 'unknown':
      return 'Unknown sign-in method'
  }
}

function SessionRow({
  session,
  signOut,
  signOutOthers,
}: {
  session: SignedInDevice
  signOut(): void
  signOutOthers?: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const hiding = useStore(s => s.streamer || s.settings.session_addresses === 'off')
  const address = (value?: string | null, location?: string | null) =>
    !hiding && (value || location) ? (
      <Covered what="address" look="break-all">
        {' · '}
        {[value, location].filter(Boolean).join(' · ')}
      </Covered>
    ) : null
  return (
    <Surface
      as="li"
      pad="md"
      gap="sm"
      tone="low"
      radius="lg"
      {...longPress((x, y) => {
        if (current())
          openActionMenu(
            x,
            y,
            { kind: 'account_session', now: current, signOut, signOutOthers },
            undefined,
            account
          )
      })}
    >
      <Row gap="sm" wrap>
        <MonitorSmartphone size={18} aria-hidden />
        <strong className="min-w-0 break-words text-sm">{session.client}</strong>
        {session.current && <span className="text-xs text-primary">This device</span>}
      </Row>
      <Stack gap="2xs" look="text-xs text-on-surface-variant">
        <p>
          {signInMethod(session)}
          {session.two_factor_by ? (
            <> · Two-factor by {session.two_factor_by}</>
          ) : (
            session.two_factor && ' · Two-factor verified'
          )}
        </p>
        <p>
          Signed in <SessionTime seconds={session.created_at} />
          {address(session.first_address, session.first_location)}
        </p>
        <p>
          Last active <SessionTime seconds={session.last_active_at} />
          {address(session.last_address, session.last_location)}
        </p>
      </Stack>
      <Button variant="danger" size="sm" place="self-start" onClick={signOut}>
        Sign out
      </Button>
    </Surface>
  )
}

type SignOut = Pick<SignedInDevice, 'id' | 'current' | 'client'> | 'others'

function SignOutDialog({
  target,
  close,
  changed,
}: {
  target: SignOut
  close(): void
  changed(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const self = target !== 'others' && target.current
  const e2eeOn = useStore(s => s.settings.e2ee === true)
  const [removeE2ee, setRemoveE2ee] = useState(false)
  return (
    <Dialog
      title={target === 'others' ? 'Sign out all other sessions?' : 'Sign out of this session?'}
      compact
      layer="confirm"
      onClose={close}
    >
      <Stack gap="lg">
        <p className="text-sm">
          {target === 'others' ? 'You’ll stay signed in on this device.' : target.client}
        </p>
        {self ? (
          <Button
            variant="danger"
            onClick={() => {
              if (current()) void account.store.getState().logout()
            }}
          >
            Sign out
          </Button>
        ) : (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                {target === 'others' && e2eeOn && (
                  <CheckRow
                    data-e2ee-remove
                    checked={removeE2ee}
                    onChange={setRemoveE2ee}
                    label="Also remove their encryption access"
                  />
                )}
                <ReAuthPrompt
                  purpose="sign_out_sessions"
                  context={target === 'others' ? '*' : target.id}
                  links={links ?? []}
                  onBody={async reauth => {
                    if (!current()) return
                    await sendTo(
                      account,
                      signOutSessions(
                        target === 'others' ? null : target.id,
                        reauth,
                        target === 'others' && e2eeOn && removeE2ee
                      )
                    )
                    if (current()) {
                      changed()
                      close()
                    }
                  }}
                />
              </>
            )}
          </SignInLinks>
        )}
        <Button onClick={close}>Cancel</Button>
      </Stack>
    </Dialog>
  )
}

function HostedSessions() {
  const revision = useStore(s => s.sessionsRevision)
  const addressPolicy = useStore(s => s.settings.session_addresses)
  const [target, setTarget] = useState<SignOut | null>(null)
  const [load, source] = useAccountPages<SignedInDevice>(sessionPage, row => row.id, [
    revision,
    addressPolicy,
  ])
  return (
    <>
      <Loaded load={load} what="your sessions" empty="No signed-in devices.">
        {pages => {
          const others = pages.items.some(row => !row.current) || !!pages.more
          const signOutOthers = others ? () => setTarget('others') : undefined
          return (
            <Stack gap="md">
              <Stack as="ul" gap="xs">
                {pages.items.map(row => (
                  <SessionRow
                    key={row.id}
                    session={row}
                    signOut={() =>
                      setTarget({ id: row.id, current: row.current, client: row.client })
                    }
                    signOutOthers={signOutOthers}
                  />
                ))}
              </Stack>
              <More pages={pages} label="Show more sessions" />
              {signOutOthers && (
                <Button variant="danger" place="self-start" onClick={signOutOthers}>
                  Sign out all other sessions
                </Button>
              )}
            </Stack>
          )
        }}
      </Loaded>
      {target && (
        <SignOutDialog target={target} close={() => setTarget(null)} changed={source.refresh} />
      )}
    </>
  )
}

export function SessionsSection() {
  const info = useStore(s => s.instance)
  const peers = useStore(s => s.settings.p2p)
  const approvals = useStore(s => s.settings.oauth_provider === true)
  const username = useStore(s => s.me?.username)
  return (
    <Stack gap="xl">
      <SecurityGroup title="Signed-in devices">
        {approvals && <ApproveDeviceButton />}
        {info?.features?.sessions ? (
          <HostedSessions key={username} />
        ) : (
          <p className="text-sm text-on-surface-variant">
            This site does not provide a session list.
          </p>
        )}
      </SecurityGroup>
      {peers && <PeerSessionDevices />}
      <EncryptionSection />
    </Stack>
  )
}
