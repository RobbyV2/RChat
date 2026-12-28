'use client'

import { useMemo, type ReactNode } from 'react'
import { useStore } from '../lib/client/react'
import { profileBannerSvg } from '../lib/profile_banner'
import { PictureMenu } from './picture_menu'

const HEIGHT = { xs: 'h-8', sm: 'h-10', md: 'h-14', lg: 'h-16', xl: 'h-24' } as const

// Only a profile's banner has artwork and opens the viewer. The other strips are color swatches.
export function ProfileBanner({
  background,
  size,
  rounded = false,
  profile,
  available = true,
  room,
  data,
  children,
}: {
  background: string | null | undefined
  size: keyof typeof HEIGHT
  rounded?: boolean
  profile?: string
  available?: boolean
  room?: string
  data?: Record<`data-${string}`, string>
  children?: ReactNode
}) {
  const visible = !useStore(s => s.streamer) && available
  const src = useMemo(
    () =>
      visible && profile && background
        ? `data:image/svg+xml;utf8,${encodeURIComponent(profileBannerSvg(profile, background))}`
        : null,
    [visible, profile, background]
  )
  return (
    <div
      aria-hidden={profile ? undefined : true}
      {...data}
      style={{ background: background ?? undefined }}
      className={`relative shrink-0 ${HEIGHT[size]}${rounded ? ' rounded-lg' : ''}`}
    >
      {src && profile && background && (
        <>
          <img
            src={src}
            alt=""
            draggable={false}
            className="pointer-events-none absolute inset-0 size-full rounded-inherit object-cover object-right forced-colors:hidden"
          />
          <PictureMenu subject={{ kind: 'banner', seed: profile, background, room }} />
        </>
      )}
      {children}
    </div>
  )
}
