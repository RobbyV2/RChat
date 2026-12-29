'use client'

import type { ReactNode } from 'react'
import { useLive } from '../../lib/place/react'
import { useLiveSessions, useAccount } from '../../lib/client/react'
import { checks } from '../../lib/trust/checks'
import { CHECK_LEAD, PAUSED_LINE, checkLine, checkShown } from '../../lib/trust/view'
import { accountLabel } from '../../lib/names'
import { openActionMenu } from '../../lib/actions/menu'
import { useMedia } from '../../lib/use_media'
import { longPress } from '../context_menu'
import { Button } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { useNow } from '../timeout_dialog'
import { CheckRing } from './progress'

const menu = (x: number, y: number) => openActionMenu(x, y, { kind: 'trust', where: 'chip' })

// The device's check while it runs longer than a moment, at the bottom of the channel list on
// wide screens and above the navigation on phones: how long is left, and Cancel. A cancelled
// check of this account's instance says so until the next request starts it again, with Resume.
// Right-click or long-press: Cancel, Settings.
export function TrustChip({ phone = false }: { phone?: boolean }) {
  const wide = useMedia('(width >= 48rem)')
  if (wide === phone) return null
  return <Chip phone={phone} />
}

function Placed({ phone, children }: { phone: boolean; children: ReactNode }) {
  return phone ? (
    <Inset pad="sm" place="order-last shrink-0 keyboard:hidden">
      {children}
    </Inset>
  ) : (
    <Inset pad="sm" place="shrink-0">
      {children}
    </Inset>
  )
}

// The chip itself, wherever it is placed.
export function Chip({ phone }: { phone: boolean }) {
  const account = useAccount()
  const { running, paused } = useLive(checks)
  const accounts = useLiveSessions().length
  const now = useNow(running !== null, 500)
  if (running && checkShown(running, now)) {
    const line = checkLine(running, now, accounts)
    return (
      <Placed phone={phone}>
        <Surface
          role="status"
          aria-live="polite"
          data-trust-chip=""
          pad="sm"
          tone="high"
          radius="lg"
          {...longPress(menu)}
        >
          <Row gap="sm" wrap justify="end">
            <Row gap="sm" place="grow basis-32">
              <CheckRing progress={running.progress} />
              <span className="min-w-0 flex-1 text-sm wrap-anywhere text-on-surface">
                {CHECK_LEAD}
                {line.account && <Name of={accountLabel(line.account)} before=" for " />}
                {line.rest}
              </span>
            </Row>
            <Button title="Cancel the device check" onClick={running.cancel}>
              Cancel
            </Button>
          </Row>
        </Surface>
      </Placed>
    )
  }
  if (!paused.includes(account.conn.origin)) return null
  return (
    <Placed phone={phone}>
      <Surface
        role="status"
        aria-live="polite"
        data-trust-chip="paused"
        pad="sm"
        tone="high"
        radius="lg"
        {...longPress(menu)}
      >
        <Stack gap="xs">
          <span className="text-sm text-on-surface-variant">{PAUSED_LINE}</span>
          <Row gap="sm" justify="end">
            <Button
              title="Start the device check again"
              onClick={() => void account.conn.trust.solve('general', { priority: 'foreground' })}
            >
              Resume
            </Button>
          </Row>
        </Stack>
      </Surface>
    </Placed>
  )
}
