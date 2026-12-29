'use client'

import type { ComponentProps, ReactNode } from 'react'
import { Composer } from './composer'
import { useCompose } from '../lib/place/use_composer'
import { useGate } from './composer_gate'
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
  const { gate, shut } = useGate(useCompose('main'))
  const editor = sheet ? <SelectionBar scope={scope} sheet /> : <Composer />
  // Joining explains the restriction. Keep other notices and selection actions available.
  const readOnly = !sheet && gate?.kind === 'noSend'
  return (
    <div
      className={
        shut
          ? 'relative max-h-3/5 shrink-0 overflow-y-auto overscroll-contain'
          : 'relative shrink-0'
      }
    >
      <ComposerStatus />
      <JoinBanner fallback={readOnly && editor} />
      {children}
      {!readOnly && editor}
    </div>
  )
}
