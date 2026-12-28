'use client'

import { useEffect, useState, type ReactNode } from 'react'
import { picturesShown } from '../lib/avatar_setting'
import { useAvatarView } from '../lib/avatar_view'
import { remotePicture, type Picture } from '../lib/fed/lookup'
import type { UserRef } from '../lib/types'
import { PictureOver } from './avatar_picture'
import { Refreshed, useAccountWork } from './loaded'
import { PictureMenu } from './picture_menu'

export function FedPicture({
  picture,
  size,
  profile,
  children,
}: {
  picture: Picture | null
  size: number
  profile?: UserRef
  children: ReactNode
}) {
  const show = picturesShown(useAvatarView())
  const render = (blob: Blob | null) => {
    const layer = blob ? (
      <ImageLayer blob={blob} size={size}>
        {children}
      </ImageLayer>
    ) : (
      children
    )
    return profile ? (
      <PictureMenu subject={{ kind: 'remote', user: profile, blob }}>{layer}</PictureMenu>
    ) : (
      layer
    )
  }
  return show && picture ? (
    <CheckedPicture picture={picture}>{render}</CheckedPicture>
  ) : (
    render(null)
  )
}

function CheckedPicture({
  picture,
  children,
}: {
  picture: Picture
  children: (blob: Blob | null) => ReactNode
}) {
  const server = 'server' in picture
  const [load] = useAccountWork(
    (account, signal) => remotePicture(account, picture, signal).catch(() => null),
    [picture.host, server, server ? picture.server : picture.username, server && picture.password]
  )
  return (
    <Refreshed load={load} known={null}>
      {children}
    </Refreshed>
  )
}

function ImageLayer({ blob, size, children }: { blob: Blob; size: number; children: ReactNode }) {
  const [url, setUrl] = useState<{ blob: Blob; src: string } | null>(null)
  useEffect(() => {
    const src = URL.createObjectURL(blob)
    setUrl({ blob, src })
    return () => URL.revokeObjectURL(src)
  }, [blob])
  return (
    <PictureOver size={size} src={url?.blob === blob ? url.src : null}>
      {children}
    </PictureOver>
  )
}
