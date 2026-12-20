'use client'
import { useEffect, useState } from 'react'
import { useRouter } from 'next/navigation'
import { ButtonLink } from '../components/controls'
import { Surface } from '../components/layout'
import { DeviceApproval } from '../components/oauth/device'
import { SlowCheckDialog } from '../components/trust/slow_confirm'
import { selectPageAccount } from '../lib/client/account_paths'
import { watchPagePolicy } from '../lib/client/hosted_policy'
import { AccountProvider, useStore } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import { loadPermissionRules } from '../lib/perms_load'
import { ownInstance } from '../lib/instances'
import { restoreStreamer, restoreTheme } from '../lib/start'

function Approval() {
  const me = useStore(s => s.me)
  const guest = useStore(s => s.guest)
  const router = useRouter()
  if (!me || guest)
    return (
      <p>
        Sign in to your account first.{' '}
        <ButtonLink href="/login/?next=%2Fdevice%2F">Sign in</ButtonLink>
      </p>
    )
  return (
    <>
      <SlowCheckDialog />
      <DeviceApproval key={me.username} close={() => router.replace('/')} />
    </>
  )
}

export default function DevicePage() {
  const [account, setAccount] = useState<AccountSession | null | undefined>(undefined)
  useEffect(() => {
    // A URL can only open an empty form. Drop any query or fragment before
    // loading a session and never forward either to sign-in.
    window.history.replaceState(window.history.state, '', '/device/')
    let active = true
    const stop = watchPagePolicy(() => {
      const session = selectPageAccount('/device/', null)
      if (!session || session.conn.origin !== ownInstance()?.origin) {
        setAccount(null)
        return
      }
      restoreStreamer(session)
      restoreTheme(session)
      void Promise.all([session.store.getState().bootstrap(false), loadPermissionRules()])
        .then(() => {
          if (active) setAccount(session)
        })
        .catch(() => {
          if (active) setAccount(null)
        })
    })
    return () => {
      active = false
      stop()
    }
  }, [])
  return (
    <main className="mx-auto flex min-h-app w-full max-w-lg flex-col justify-center safe-x-3">
      <Surface tone="low" radius="lg" pad="lg" gap="lg">
        <h1 className="text-xl font-medium">Approve a sign-in</h1>
        {account === undefined ? (
          <p role="status">Checking your session…</p>
        ) : account === null ? (
          <p>Open this page at your RChat site, or use the device approval action in Settings.</p>
        ) : (
          <AccountProvider session={account}>
            <Approval />
          </AccountProvider>
        )}
      </Surface>
    </main>
  )
}
