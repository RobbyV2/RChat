'use client'

import { useEffect, useMemo, useState } from 'react'
import { ShieldAlert, X } from 'lucide-react'
import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import type { P2pApp } from '../../lib/p2p/app/runtime'
import type { P2pMessage } from '../../lib/p2p/dm'
import { answered, offered } from '../../lib/p2p/rule_hide'
import { flaggedIds, guardDocs, roomGuards } from '../../lib/p2p/rule_guard'
import {
  HIDDEN,
  HIDE_FLAGGED,
  HIDE_FLAGGED_NOT_NOW,
  HIDE_FLAGGED_NOTE,
  HIDE_FLAGGED_OFFER,
  HIDE_FLAGGED_ON,
  SHOW,
} from '../../lib/guard_text'
import { Button, IconButton, LinkButton } from '../controls'
import { Row, Surface } from '../layout'
import { SettingNotes, SettingSwitch } from '../settings_fields'

// "Also hide what this server's rules flag", for the P2P identity this account runs.
export function RuleHideSwitch() {
  const identity = useP2pApp()
  const on = useP2p(s => s.ruleHide.on)
  if (!identity) return null
  return (
    <div>
      <SettingSwitch
        label={HIDE_FLAGGED}
        value={on}
        onChange={v =>
          identity.p2pServer.setRuleHide({ ...identity.useP2p.getState().ruleHide, on: v })
        }
      />
      <SettingNotes>
        <p className="text-xs text-on-surface-variant">{HIDE_FLAGGED_NOTE}</p>
      </SettingNotes>
    </div>
  )
}

export interface RuleHidden {
  has: (id: string) => boolean
  // False while the messages given are still being checked.
  settled: boolean
}

const NONE: ReadonlySet<string> = new Set()

// The messages of a P2P server channel its guard rules flag, while this reader hides them; none
// while hiding is off. `me` is never hidden from itself.
export function useRuleHidden(
  identity: P2pApp,
  room: string,
  ch: string | null,
  messages: readonly P2pMessage[],
  me: string | null
): RuleHidden {
  const on = useP2p(s => s.ruleHide.on)
  const [checked, setChecked] = useState<{
    of: readonly P2pMessage[] | null
    ids: ReadonlySet<string>
  }>({ of: null, ids: NONE })
  useEffect(() => {
    const host = identity.p2pServer.onboardingHost()
    if (!on || !ch || !host) {
      setChecked({ of: messages, ids: NONE })
      return
    }
    let live = true
    void roomGuards(host, room)
      .then(check => {
        if (live) setChecked({ of: messages, ids: flaggedIds(on, messages, ch, me, check) })
      })
      .catch(() => {
        if (live) setChecked({ of: messages, ids: NONE })
      })
    return () => {
      live = false
    }
  }, [identity, on, room, ch, messages, me])
  return useMemo(
    () => ({ has: (id: string) => checked.ids.has(id), settled: !on || checked.of === messages }),
    [checked, on, messages]
  )
}

// The last value given while `settled`.
export function useSettled<T>(value: T, settled: boolean): T {
  const [kept, setKept] = useState(value)
  if (settled && kept !== value) setKept(value)
  return settled ? value : kept
}

export function useShown() {
  const [shown, setShown] = useState<ReadonlySet<string>>(() => new Set())
  return useMemo(
    () => ({
      has: (id: string) => shown.has(id),
      show: (id: string) => setShown(cur => new Set(cur).add(id)),
    }),
    [shown]
  )
}

// A message this reader hides, until Show.
export function RuleHiddenRow({ onShow }: { onShow: () => void }) {
  return (
    <div data-rule-hidden className="text-sm text-on-surface-variant">
      <Surface tone="plain" radius="none" pad="lg" inset="bar">
        <Row gap="sm">
          <ShieldAlert size={14} aria-hidden className="shrink-0" />
          <span>{HIDDEN}</span>
          <span aria-hidden>·</span>
          <LinkButton onClick={onShow}>{SHOW}</LinkButton>
        </Row>
      </Surface>
    </div>
  )
}

// Offered once per P2P server, the first time it has guard rules: either answer is kept. The
// room's docs are read again whenever `latest`, the newest message, changes.
export function RuleHideOffer({ room, latest }: { room: string; latest: string | null }) {
  const identity = useP2pApp()
  const choice = useP2p(s => s.ruleHide)
  const [guarded, setGuarded] = useState(false)
  const asked = offered(choice, room)
  useEffect(() => {
    const host = identity?.p2pServer.onboardingHost()
    if (!host || asked || choice.on) return
    let live = true
    void host.docs
      .roomDocs(room)
      .then(docs => {
        if (live) setGuarded(guardDocs(docs).length > 0)
      })
      .catch(() => {})
    return () => {
      live = false
    }
  }, [identity, room, asked, choice.on, latest])
  if (!identity || asked || choice.on || !guarded) return null
  const answer = (on: boolean | null) =>
    identity.p2pServer.setRuleHide(answered(identity.useP2p.getState().ruleHide, room, on))
  return (
    <Surface pad="md" tone="plain" radius="none">
      <Surface pad="md" gap="sm" tone="high" data-rule-hide-offer>
        <Row gap="sm" align="start">
          <ShieldAlert size={16} aria-hidden className="shrink-0 text-on-surface-variant" />
          <p className="min-w-0 flex-1 text-sm text-on-surface">{HIDE_FLAGGED_OFFER}</p>
          <IconButton
            icon={X}
            label="Dismiss"
            tone="inherit"
            size="sm"
            onClick={() => answer(null)}
            place="shrink-0"
          />
        </Row>
        <Row gap="sm" justify="end">
          <Button onClick={() => answer(null)}>{HIDE_FLAGGED_NOT_NOW}</Button>
          <Button variant="filled" onClick={() => answer(true)}>
            {HIDE_FLAGGED_ON}
          </Button>
        </Row>
      </Surface>
    </Surface>
  )
}
