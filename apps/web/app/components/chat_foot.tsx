'use client'

import type { ComponentProps, ReactNode } from 'react'
import { Composer } from './composer'
import { JoinBanner } from './onboarding_join'
import { SelectionBar } from './selection'
import { ComposerStatus } from './typing_indicator'

// What sits under a conversation's list, hosted or P2P: who is typing, the join banner, what
// the place says before its composer (`children`), then the composer, or the selection's sheet
// while messages are picked on a narrow screen (`sheet`).
export function ChatFoot({
  scope,
  sheet,
  children,
}: {
  scope: ComponentProps<typeof SelectionBar>['scope']
  sheet: boolean
  children?: ReactNode
}) {
  return (
    <div className="relative shrink-0">
      <ComposerStatus />
      <JoinBanner />
      {children}
      {sheet ? <SelectionBar scope={scope} sheet /> : <Composer />}
    </div>
  )
}
