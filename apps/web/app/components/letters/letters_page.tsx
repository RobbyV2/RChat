'use client'

import { useEffect, useMemo, useRef } from 'react'
import { ArrowLeft } from 'lucide-react'
import { sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import {
  canOpenLetters,
  hostedLetterCounts,
  letterComposeIntent,
} from '../../lib/letters/navigation'
import { lettersService } from '../../lib/letters/remote'
import { sealedMail } from '../../lib/letters/sealed_mail'
import { accountLabel } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { formatQualified } from '../../lib/qualified'
import { IconButton } from '../controls'
import { Row, Surface } from '../layout'
import { Name } from '../name'
import { LetterSources } from './letter_sources'
import { LettersPanel } from './letters_panel'

function Mailbox({ username }: { username: string }) {
  const account = useAccount()
  const session = useStore(() => account.lifetime.sessionMark())
  const counts = useLive(hostedLetterCounts(account))
  const request = useLive(letterComposeIntent(account))
  const service = useMemo(
    () =>
      lettersService(
        async action => {
          if (
            session.aborted ||
            account.store.getState().me?.username !== username ||
            !canOpenLetters(account.store.getState())
          )
            throw new Error('Open Letters again with the same account.')
          return account.lifetime.live(sendTo(account, action))
        },
        sealedMail(account, username)
      ),
    [account, session, username]
  )
  // Acknowledge only the request rendered by the hosted composer. Its identity
  // and its draft stay mounted if New letter is used a second time.
  useEffect(() => {
    request?.consume()
  }, [request])
  return (
    <LetterSources expanded accountUnread={counts?.inbox} composeIntent={request?.id}>
      <LettersPanel
        expanded
        composeIntent={request?.id}
        composeRecipient={request?.recipient}
        service={service}
        account={username}
        home={account.conn.origin}
        storage={account.handoff}
      />
    </LetterSources>
  )
}

export function LettersPage() {
  const account = useAccount()
  const username = useStore(s => (canOpenLetters(s) ? s.me?.username : undefined))
  const goHome = useStore(s => s.goHome)
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    if (document.activeElement === document.body) heading.current?.focus({ preventScroll: true })
  }, [])
  return (
    <Surface
      as="section"
      aria-label="Letters"
      data-letters-page=""
      tone="plain"
      radius="none"
      pad="none"
      safe="all"
      place="min-h-0 min-w-0 w-full max-w-full flex-1"
      look="@container/letters wrap-anywhere"
    >
      <Surface
        as="header"
        row
        gap="sm"
        tone="plain"
        radius="none"
        border="bottom"
        pad="sm"
        inset="sides"
        look="min-h-12"
        place="min-w-0 max-w-full shrink-0"
      >
        <IconButton icon={ArrowLeft} label="Back to Home" onClick={() => goHome()} />
        <Row gap="sm" align="baseline" place="flex-1">
          <h1 ref={heading} tabIndex={-1} className="shrink-0 text-lg font-semibold">
            Letters
          </h1>
          {username && (
            <Name
              of={accountLabel(formatQualified(username, account.conn.host))}
              before="@"
              dir="ltr"
              fit
              place="min-w-0 max-w-full md:ml-auto"
              look="truncate text-sm text-on-surface-variant"
            />
          )}
        </Row>
      </Surface>
      {username ? (
        <Mailbox
          key={JSON.stringify([account.renderKey, account.conn.origin, username])}
          username={username}
        />
      ) : (
        <Surface role="status" tone="plain" pad="md">
          Letters are unavailable for this account.
        </Surface>
      )}
    </Surface>
  )
}
