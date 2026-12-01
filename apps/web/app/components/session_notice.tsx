'use client'

import { useRef, useState } from 'react'
import { dismissSignIn, newSignIn } from '../lib/account_sessions'
import { known, sendTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { openAccountNotice } from '../lib/client/notice_owner'
import { bannerLook } from '../lib/controls'
import { errorText } from '../lib/store'
import { LinkButton } from './controls'
import { Row } from './layout'
import { Refreshed, useAccountSource } from './loaded'
import { ViewActorTag } from './view_actor'

export function SessionNoticeBanner({ covered }: { covered: boolean }) {
  const account = useAccount()
  const enabled = useStore(s => !!s.me && !s.guest && !!s.instance?.features?.sessions)
  const revision = useStore(s => s.sessionsRevision)
  const blocked = useStore(s => s.activeDialog !== null)
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const [load, source] = useAccountSource(
    signal => (enabled ? newSignIn(signal) : known(null)),
    [enabled, revision]
  )
  if (!enabled || covered || blocked) return null
  return (
    <Refreshed load={load} known={null} what="new sign-ins">
      {(notice, status) =>
        notice ? (
          <div
            role="status"
            className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
          >
            <Row gap="md" lineGap="2xs" wrap justify="center">
              <ViewActorTag />
              <span>New sign-in: {notice.client}</span>
              <LinkButton
                tone="inherit"
                underlined
                onClick={() =>
                  void openAccountNotice(account, () =>
                    account.store.getState().openDialog({ kind: 'settings', section: 'sessions' })
                  )
                }
              >
                View sessions
              </LinkButton>
              <LinkButton
                tone="inherit"
                disabled={busy}
                onClick={async () => {
                  if (pending.current) return
                  pending.current = true
                  const mark = account.lifetime.sessionMark()
                  setBusy(true)
                  try {
                    await sendTo(account, dismissSignIn(notice.id))
                    if (mark === account.lifetime.sessionMark()) source.refresh()
                  } catch (error) {
                    if (mark === account.lifetime.sessionMark())
                      account.store.getState().showToast(errorText(error))
                  } finally {
                    pending.current = false
                    setBusy(false)
                  }
                }}
              >
                Dismiss
              </LinkButton>
              {status}
            </Row>
          </div>
        ) : null
      }
    </Refreshed>
  )
}
