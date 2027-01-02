'use client'

import { ProtectionBanner } from './protection_banner'
import { Name } from './name'
import { personCalled, unnamed } from '../lib/names'
import { AccountProvider, useLiveSessions } from '../lib/client/react'
import { plays } from '../lib/motion/play'
import { useStore } from '../lib/store'
import { temporaryNotice } from '../lib/temp_password'
import { ViewActorTag } from './view_actor'
import { SessionNoticeBanner } from './session_notice'
import { DeletionBanner } from './account_deletion'
import { E2eeBanners } from './e2ee/device_alarm'
import { BackupOffer } from './p2p/backups'
import { SasRequest } from './p2p/sas_request'
import { LabelText } from './instance_badge'
import { NoticeStack } from './notice_stack'
import { time } from '../lib/platform/time'
import type { RChatState } from '../lib/store_types'
import { Banner, BannerAction, BannerStack } from './banner'
import { ProxyBanner } from './trust/proxy_banner'
import { NetworkBanner } from './network_banner'
import { ConnectionBanner, StreamerBanner } from './app_banners'
import dynamic from 'next/dynamic'
import { pushSupported } from '../lib/platform/web_notifications'

const PushSync = dynamic(() => import('./push_device').then(m => m.PushSync), { ssr: false })

// Shown while the account signed in with a temporary password it has not replaced, in the
// place of the error and the toast, which take it while they show. A dialog hides it.
function TemporaryPassword() {
  const temporary = useStore(s => s.me?.password_temporary ?? null)
  const openDialog = useStore(s => s.openDialog)
  const covered = useStore(s => s.activeDialog !== null)
  if (!temporary || covered) return null
  return (
    <Banner
      tone="notice"
      data={{ 'data-temporary-password': '' }}
      actor={<ViewActorTag />}
      actions={
        <BannerAction onClick={() => openDialog({ kind: 'settings', section: 'profile' })}>
          Change it
        </BannerAction>
      }
    >
      {temporaryNotice(temporary, Math.floor(time().now() / 1000))}
    </Banner>
  )
}

function RecoveryReminder() {
  const text = useStore(s => s.recoveryReminder)
  const dismiss = useStore(s => s.dismissRecoveryReminder)
  const open = useStore(s => s.openDialog)
  if (!text) return null
  return (
    <Banner
      tone="notice"
      actor={<ViewActorTag />}
      dismiss={{ label: unnamed('Dismiss recovery code reminder'), run: dismiss }}
      actions={
        <BannerAction
          onClick={() => {
            dismiss()
            open({ kind: 'settings', section: 'security', focus: 'recovery_codes' })
          }}
        >
          Get new ones
        </BannerAction>
      }
    >
      {text}
    </Banner>
  )
}

// The error or toast at the top, and the notices.
function AccountBanners() {
  const toast = useStore(s => s.toast)
  const error = useStore(s => s.error)
  const push = useStore(s => !!s.me && !s.guest && !!s.instance?.features?.web_push)
  const modal = useStore(s => s.activeDialog !== null)
  return (
    <>
      {error && (
        <Banner tone="danger" role="alert" actor={<ViewActorTag />}>
          <LabelText text={error} />
        </Banner>
      )}
      {toast && !error && <Toast toast={toast} />}
      <ConnectionBanner />
      <ProxyBanner />
      <SessionNoticeBanner covered={!!error || !!toast} />
      <BackupOffer />
      {push && pushSupported() && <PushSync />}
      {!error && !toast && <TemporaryPassword />}
      {!error && !toast && !modal && <ProtectionBanner />}
      {!error && !toast && !modal && <RecoveryReminder />}
      {!error && !toast && <DeletionBanner />}
      {!error && !toast && <E2eeBanners />}
      {!error && !toast && !modal && <SasRequest />}
    </>
  )
}

// A short message after something was done, until it fades.
function Toast({ toast }: { toast: NonNullable<RChatState['toast']> }) {
  return (
    <Banner tone="inverse" ref={plays('toast')} actor={<ViewActorTag peer={toast.peer} />}>
      <LabelText text={toast.text} />
      {toast.name && (
        <>
          {' '}
          <Name of={personCalled(toast.name)} look="font-medium" />
        </>
      )}
    </Banner>
  )
}

// The banners at the top of the screen: each signed-in account's, and this device's.
export function Banners() {
  const sessions = useLiveSessions()
  return (
    <div className="banner-stack">
      <BannerStack>
        <NetworkBanner />
        {sessions.map(session => (
          <AccountProvider key={session.renderKey} session={session}>
            <AccountBanners />
          </AccountProvider>
        ))}
        <StreamerBanner />
      </BannerStack>
      <NoticeStack sessions={sessions} />
    </div>
  )
}
