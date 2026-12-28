'use client'

import { useLive } from '../../lib/place/react'
import { checks } from '../../lib/trust/checks'
import { checkShown, leftMs, shortWords } from '../../lib/trust/view'
import { LinkButton } from '../controls'
import { Row, Stack } from '../layout'
import { useNow } from '../timeout_dialog'
import { CheckBar } from './progress'

// Under a sign-in, sign-up, recovery or join button, while its check runs longer than a moment:
// how long is left, a thin bar, and Cancel. The form stays editable.
export function SignInCheck({ origin }: { origin: string }) {
  const { running } = useLive(checks)
  const now = useNow(running !== null, 500)
  if (!running || running.kind !== 'signin' || running.origin !== origin) return null
  if (!checkShown(running, now)) return null
  return (
    <Stack role="status" aria-live="polite" data-signin-check="" gap="xs">
      <Row gap="sm" justify="between" wrap>
        <span className="text-sm text-on-surface-variant">
          Checking, {shortWords(leftMs(running, now))}
        </span>
        <LinkButton size="sm" title="Cancel the device check" onClick={running.cancel}>
          Cancel
        </LinkButton>
      </Row>
      <CheckBar progress={running.progress} />
    </Stack>
  )
}
