'use client'
import { useState } from 'react'
import { useStore } from '../lib/client/react'
import { banner } from '../lib/identity/protections'
import { unnamed } from '../lib/names'
import { Banner, BannerAction } from './banner'
import { ViewActorTag } from './view_actor'
export const date = (seconds: number) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
    year: 'numeric',
  })

export function ProtectionBanner({ settings = false }: { settings?: boolean }) {
  const summary = useStore(s => s.me?.protections)
  const open = useStore(s => s.openDialog)
  const [hidden, hide] = useState(false)
  const notice = banner(summary ?? null, date, hidden)
  if (!notice || notice.key === 'new_password') return null
  const setup = () =>
    open({
      kind: 'settings',
      section: 'security',
      focus: notice.key === 'totp' ? 'totp_on' : 'backup_phrase',
    })
  return (
    <Banner
      tone="notice"
      actor={settings ? undefined : <ViewActorTag />}
      actions={<BannerAction onClick={setup}>{notice.action}</BannerAction>}
      dismiss={
        settings ? undefined : { label: unnamed('Dismiss setup reminder'), run: () => hide(true) }
      }
    >
      {notice.text}
    </Banner>
  )
}
