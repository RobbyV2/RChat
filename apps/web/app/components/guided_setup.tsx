'use client'

import { useState, type ReactNode } from 'react'
import { ask, asked, known, ops } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { guidedSetup, setupRequired, type MeProtections } from '../lib/identity/protections'
import { handleName } from '../lib/names'
import { AdminHost } from './admin/admin_host'
import { PhraseSettings } from './backup_phrase/phrase_settings'
import { Button } from './controls'
import { Stack, Row, Surface } from './layout'
import { Loaded, useAccountRequest } from './loaded'
import { Name } from './name'
import { FactorDialog } from './settings/security/two_factor'
import { PasswordSection } from './settings_menu'

import { date } from './protection_banner'
function AdminRepair() {
  const open = useStore(s => s.openAdmin)
  const permitted = useAccountRequest(
    () =>
      asked(
        ask.call(ops.admin_protections, {}),
        result => result.no_usable_admin,
        () => false
      ),
    []
  )
  return (
    <Loaded load={permitted} skeleton={null} what="account recovery options">
      {allowed =>
        allowed && (
          <Button onClick={() => open('security')}>
            Change requirements in Site administration
          </Button>
        )
      }
    </Loaded>
  )
}

function Steps({
  summary,
  later,
  begin,
}: {
  summary: MeProtections
  later(): void
  begin(): void
}) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const instance = useStore(s => s.instance?.name ?? account.conn.host)
  const site = useStore(s => s.instance?.auth?.providers)
  const providers = (site ?? []).map(p => ({ provider: p.id, name: p.name }))
  const keys = summary.unmet.map(u => u.key)
  const status = useAccountRequest(
    () =>
      me?.protections
        ? asked(ask.call(ops.status, {}), s => s.required.map(r => r.key))
        : known(keys),
    [keys.join(',')]
  )
  const refresh = useStore(s => s.checkSession)
  const logout = useStore(s => s.logout)
  const peer = useP2pApp()
  const local = useP2p(s => !!s.account)
  return (
    <Stack gap="none" place="h-app overflow-y-auto overscroll-contain">
      <Surface tone="plain" pad="xl" gap="lg" place="w-full max-w-xl self-center" radius="none">
        <p className="text-sm wrap-anywhere text-on-surface-variant">
          {instance} · {me && <Name of={handleName(me.username, true)} />}
        </p>
        <Loaded load={status} what="required account setup">
          {required => {
            const model = guidedSetup(summary, required, date, instance)
            return (
              <>
                <h1 className="text-xl font-semibold">{model.heading}</h1>
                <Stack as="ol" gap="sm">
                  {model.steps.map(step => (
                    <Row key={step.key} as="li" gap="md" justify="between">
                      <span className="min-w-0 wrap-anywhere">{step.label}</span>
                      <strong
                        className={
                          step.state === 'Now' ? 'text-primary' : 'text-on-surface-variant'
                        }
                      >
                        {step.state}
                      </strong>
                    </Row>
                  ))}
                </Stack>
                {model.current === 'new_password' && <PasswordSection links={[]} />}
                {model.current === 'totp' && (
                  <Button variant="filled" size="md" onClick={begin}>
                    Set up an authenticator app
                  </Button>
                )}
                {model.current === 'backup_phrase' && (
                  <PhraseSettings
                    links={providers}
                    onSaved={() => void refresh()}
                    label="Save a backup phrase"
                  />
                )}
                {model.later && <p>{model.later}</p>}
              </>
            )
          }}
        </Loaded>
        <Row gap="sm" wrap>
          {!summary.restricted && <Button onClick={later}>Later</Button>}
          <Button onClick={() => void refresh()}>Check again</Button>
          {local && peer && <Button onClick={() => peer.p2p.openHome()}>Open local P2P</Button>}
          <Button onClick={logout}>Sign out</Button>
        </Row>
        {me?.is_site_admin && summary.restricted && <AdminRepair />}
      </Surface>
      {me?.is_site_admin && <AdminHost />}
    </Stack>
  )
}

export function SetupGate({ children }: { children: ReactNode }) {
  const me = useStore(s => s.me)
  const admin = useStore(s => s.adminPage)
  const providers = useStore(s => s.instance?.auth?.providers)
  const check = useStore(s => s.checkSession)
  const local = useP2p(s => s.home || !!s.server)
  const [later, setLater] = useState<string | null>(null)
  // A live protections update can arrive before the one-time recovery codes do.
  // Keep the enrolment dialog mounted until its owner acknowledges them.
  const [enrolling, setEnrolling] = useState<MeProtections | null>(null)
  const summary: MeProtections | null =
    me?.protections ??
    (setupRequired(me) ? { restricted: true, unmet: [{ key: 'new_password' }] } : null)
  const signature = summary?.unmet.map(u => u.key + '@' + u.deadline).join(',')
  if (
    !me ||
    (!enrolling &&
      (!signature || local || (!summary?.restricted && (signature === later || admin))))
  )
    return children
  const shown = enrolling ?? summary
  if (!shown) return children
  return (
    <>
      <Steps
        summary={shown}
        later={() => setLater(signature ?? null)}
        begin={() => setEnrolling(shown)}
      />
      {enrolling && (
        <FactorDialog
          action="totp_on"
          links={(providers ?? []).map(p => ({ provider: p.id, name: p.name }))}
          close={() => setEnrolling(null)}
          changed={() => {
            setEnrolling(null)
            void check()
          }}
        />
      )}
    </>
  )
}
