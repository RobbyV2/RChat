'use client'
import { useMemo } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { alarmText } from '../../lib/e2ee/devices'
import { ctxFor } from '../../lib/actions/ctx'
import { openActionMenu } from '../../lib/actions/menu'
import { runAction } from '../../lib/actions/registry'
import { alarms } from '../../lib/slices/e2ee'
import { ViewActorTag } from '../view_actor'
import { Name } from '../name'
import { personName } from '../../lib/names'
import { asAccount, pictured } from '../../lib/people'
import { BackupBanners } from './backup'
import { Banner, BannerAction } from '../banner'

const dateOf = (secs: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(secs * 1000)

// This browser's encryption device on every screen: the notice that it was set up again, making
// the account's key when that needs a confirmation, the code a pending device shows to be
// approved, and the alarms of an approved one. A dialog hides them.
export function E2eeBanners() {
  const acct = useAccount()
  const covered = useStore(s => s.activeDialog !== null || s.e2ee.dialog !== null)
  const setup = useStore(s => s.e2ee.setup)
  const renewed = useStore(s => s.e2ee.renewed)
  const seen = useStore(s => s.e2eeRenewedSeen)
  const pending = useStore(s => s.e2ee.device?.state === 'pending' && s.e2ee.ask !== null)
  const bad = useStore(s => s.e2ee.badApproval)
  const e2ee = useStore(s => s.e2ee)
  const list = useMemo(() => alarms(e2ee), [e2ee])
  const openE2ee = useStore(s => s.e2eeDialog)
  const incoming = useStore(s => (s.e2ee.verify?.state === 'incoming' ? s.e2ee.verify.peer : null))
  const known = useStore(s =>
    incoming ? (s.dms.find(d => d.other.username === incoming)?.other ?? null) : null
  )
  const notNow = useStore(s => s.e2eeVerifyCancel)
  if (covered) return null
  const peer = incoming ? (known ?? pictured(incoming, null, 'unknown')) : null
  return (
    <>
      <BackupBanners />
      {peer && (
        <Banner
          tone="neutral"
          data={{ 'data-e2ee-verify-request': '' }}
          actor={<ViewActorTag />}
          actions={
            <>
              <BannerAction onClick={() => openE2ee({ kind: 'verify', user: peer, tab: 'emoji' })}>
                Compare emoji
              </BannerAction>
              <BannerAction onClick={notNow}>Not now</BannerAction>
            </>
          }
        >
          <Name of={personName(asAccount(peer, 'dm'))} /> wants to verify encryption keys with you
        </Banner>
      )}
      {renewed && (
        <Banner
          tone="neutral"
          data={{ 'data-e2ee-renewed': '' }}
          actor={<ViewActorTag />}
          actions={<BannerAction onClick={seen}>OK</BannerAction>}
        >
          Encryption now uses stronger keys, so this device was set up again. Messages you already
          read here stay readable.
        </Banner>
      )}
      {setup === 'needs_key' && (
        <Banner
          tone="neutral"
          actor={<ViewActorTag />}
          actions={<BannerAction onClick={() => openE2ee({ kind: 'setup' })}>Set up</BannerAction>}
        >
          Set up encryption on this device
        </Banner>
      )}
      {bad ? (
        <Banner tone="danger" role="alert" actor={<ViewActorTag />}>
          That approval didn&apos;t come from the device that read this code. Revoke this device
          from an approved one and sign in again.
        </Banner>
      ) : (
        pending && (
          <Banner
            tone="neutral"
            data={{ 'data-e2ee-pending': '' }}
            actor={<ViewActorTag />}
            actions={
              <>
                <BannerAction onClick={() => openE2ee({ kind: 'ask' })}>Show code</BannerAction>
                <BannerAction onClick={() => openE2ee({ kind: 'phrase_approve' })}>
                  Use backup phrase
                </BannerAction>
              </>
            }
          >
            Approve this device from another device, or with your backup phrase
          </Banner>
        )
      )}
      {list.map(a => {
        const target = {
          kind: 'e2ee_device' as const,
          id: a.device ?? '',
          label: a.label ?? null,
          pending: a.kind === 'own_unapproved',
        }
        return (
          <Banner
            key={`${a.kind}:${a.device ?? ''}`}
            tone="danger"
            role="alert"
            data={{ 'data-e2ee-alarm': a.kind }}
            menu={a.device ? (x, y) => openActionMenu(x, y, target, {}, acct) : undefined}
            actor={<ViewActorTag />}
            actions={
              a.kind === 'own_unapproved' && (
                <>
                  <BannerAction onClick={() => openE2ee({ kind: 'scan' })}>Approve</BannerAction>
                  <BannerAction
                    onClick={() =>
                      void runAction(
                        'e2ee_revoke_device',
                        ctxFor(acct.store.getState(), target, 'menu', acct)
                      )
                    }
                  >
                    Revoke
                  </BannerAction>
                </>
              )
            }
          >
            {alarmText(a, dateOf(a.at))}
          </Banner>
        )
      })}
    </>
  )
}
