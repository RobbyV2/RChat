'use client'

import { useState } from 'react'
import { HIDE_MEMBERS_LABEL, SITE_OFF_LINE, hideMembersLine } from '../lib/member_list'
import { notAName } from '../lib/names'
import { errorText, useStore } from '../lib/store'
import { SettingSwitch } from './settings_fields'

// One change at a time to a place's member list settings, with its refusal kept to show.
export function useMemberListWrite() {
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const run = (work: () => Promise<unknown>) => {
    if (busy) return
    setBusy(true)
    void work()
      .then(
        () => setError(null),
        (err: unknown) => setError(errorText(err))
      )
      .finally(() => setBusy(false))
  }
  return { error, busy, run }
}

// "Allow members to view the member list" of a server or a P2P server. While the site has member
// lists off it shows off and can't change.
export function AllowMemberList({
  hide,
  disabled,
  onChange,
}: {
  hide: boolean
  disabled: boolean
  onChange: (allow: boolean) => void
}) {
  const siteOn = useStore(s => s.settings.member_lists !== false)
  return (
    <SettingSwitch
      label={HIDE_MEMBERS_LABEL}
      hint={notAName(siteOn ? hideMembersLine(hide) : SITE_OFF_LINE)}
      value={siteOn && !hide}
      onChange={allow => {
        if (allow !== !hide) onChange(allow)
      }}
      disabled={disabled || !siteOn}
    />
  )
}
