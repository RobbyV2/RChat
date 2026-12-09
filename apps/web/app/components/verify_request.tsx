'use client'

import type { ReactNode } from 'react'
import { Banner, BannerAction } from './banner'

// Someone asks to verify with you by comparing emoji, an account or a P2P contact.
export function VerifyRequest({
  data,
  actor,
  name,
  onCompare,
  onNotNow,
}: {
  data: Record<`data-${string}`, string>
  actor: ReactNode
  name: ReactNode
  onCompare: () => void
  onNotNow: () => void
}) {
  return (
    <Banner
      tone="neutral"
      data={data}
      actor={actor}
      actions={
        <>
          <BannerAction onClick={onCompare}>Compare emoji</BannerAction>
          <BannerAction onClick={onNotNow}>Not now</BannerAction>
        </>
      }
    >
      {name} wants to verify with you
    </Banner>
  )
}
