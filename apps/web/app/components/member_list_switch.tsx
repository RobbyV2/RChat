'use client'

import { useRef, useState } from 'react'
import { HIDE_MEMBERS_LABEL, SITE_OFF_LINE, hideMembersLine } from '../lib/member_list'
import { notAName } from '../lib/names'
import { errorText, useStore } from '../lib/store'
import { SettingSwitch } from './settings_fields'

// One change at a time to a place's member list settings, with its refusal kept to show.
export function useMemberListWrite() {
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const run = async (work: () => Promise<unknown>) => {
    // A second activation can arrive before React paints the disabled switch.
    if (pending.current) return
    pending.current = true
    setError(null)
    setBusy(true)
    try {
      await work()
    } catch (err) {
      setError(errorText(err))
    } finally {
      pending.current = false
      setBusy(false)
    }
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
  const allowed = siteOn && !hide
  const editable = siteOn && !disabled
  return (
    <SettingSwitch
      label={HIDE_MEMBERS_LABEL}
      hint={notAName(siteOn ? hideMembersLine(hide) : SITE_OFF_LINE)}
      value={allowed}
      onChange={allow => {
        if (editable && allow !== allowed) onChange(allow)
      }}
      disabled={!editable}
    />
  )
}
