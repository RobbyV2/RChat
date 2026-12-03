'use client'
import { useMemo } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { alarmText } from '../../lib/e2ee/devices'
import { ctxFor } from '../../lib/actions/ctx'
import { openActionMenu } from '../../lib/actions/menu'
import { runAction } from '../../lib/actions/registry'
import { alarms } from '../../lib/slices/e2ee'
import { bannerLook } from '../../lib/controls'
import { longPress } from '../context_menu'
import { LinkButton } from '../controls'
import { Row } from '../layout'
import { ViewActorTag } from '../view_actor'
import { Name } from '../name'
import { personName } from '../../lib/names'
import { asAccount, pictured } from '../../lib/people'
import { BackupBanners } from './backup'

const dateOf = (secs: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(secs * 1000)

// This browser's encryption device on every screen: making the account's key when that needs a
// confirmation, the code a pending device shows to be approved, and the alarms of an approved
// one. A dialog hides them.
export function E2eeBanners() {
  const acct = useAccount()
  const covered = useStore(s => s.activeDialog !== null || s.e2ee.dialog !== null)
  const setup = useStore(s => s.e2ee.setup)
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
        <div
          role="status"
          data-e2ee-verify-request
          className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
        >
          <Row gap="md" lineGap="2xs" wrap justify="center">
            <ViewActorTag />
            <span className="min-w-0">
              <Name of={personName(asAccount(peer, 'dm'))} /> wants to verify encryption keys with
              you
            </span>
            <LinkButton
              onClick={() => openE2ee({ kind: 'verify', user: peer, tab: 'emoji' })}
              tone="inherit"
              underlined
            >
              Compare emoji
            </LinkButton>
            <LinkButton onClick={notNow} tone="inherit" underlined>
              Not now
            </LinkButton>
          </Row>
        </div>
      )}
      {setup === 'needs_key' && (
        <div
          role="status"
          className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
        >
          <Row gap="md" lineGap="2xs" wrap justify="center">
            <ViewActorTag />
            <span className="min-w-0">Set up encryption on this device</span>
            <LinkButton onClick={() => openE2ee({ kind: 'setup' })} tone="inherit" underlined>
              Set up
            </LinkButton>
          </Row>
        </div>
      )}
      {bad ? (
        <div role="alert" className={`${bannerLook} bg-error-container text-on-error-container`}>
          <Row gap="md" lineGap="2xs" wrap justify="center">
            <ViewActorTag />
            <span className="min-w-0">
              That approval didn&apos;t come from the device that read this code. Revoke this device
              from an approved one and sign in again.
            </span>
          </Row>
        </div>
      ) : (
        pending && (
          <div
            role="status"
            data-e2ee-pending
            className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
          >
            <Row gap="md" lineGap="2xs" wrap justify="center">
              <ViewActorTag />
              <span className="min-w-0">
                Approve this device from another device, or with your backup phrase
              </span>
              <LinkButton onClick={() => openE2ee({ kind: 'ask' })} tone="inherit" underlined>
                Show code
              </LinkButton>
              <LinkButton
                onClick={() => openE2ee({ kind: 'phrase_approve' })}
                tone="inherit"
                underlined
              >
                Use backup phrase
              </LinkButton>
            </Row>
          </div>
        )
      )}
      {list.map(a => {
        const target = {
          kind: 'e2ee_device' as const,
          id: a.device ?? '',
          label: a.label ?? null,
          pending: a.kind === 'own_unapproved',
        }
        const menu = a.device ? longPress((x, y) => openActionMenu(x, y, target, {}, acct)) : {}
        return (
          <div
            key={`${a.kind}:${a.device ?? ''}`}
            role="alert"
            data-e2ee-alarm={a.kind}
            className={`${bannerLook} bg-error-container text-on-error-container`}
            {...menu}
          >
            <Row gap="md" lineGap="2xs" wrap justify="center">
              <ViewActorTag />
              <span className="min-w-0">{alarmText(a, dateOf(a.at))}</span>
              {a.kind === 'own_unapproved' && (
                <>
                  <LinkButton onClick={() => openE2ee({ kind: 'scan' })} tone="inherit" underlined>
                    Approve
                  </LinkButton>
                  <LinkButton
                    onClick={() =>
                      void runAction(
                        'e2ee_revoke_device',
                        ctxFor(acct.store.getState(), target, 'menu', acct)
                      )
                    }
                    tone="inherit"
                    underlined
                  >
                    Revoke
                  </LinkButton>
                </>
              )}
            </Row>
          </div>
        )
      })}
    </>
  )
}
