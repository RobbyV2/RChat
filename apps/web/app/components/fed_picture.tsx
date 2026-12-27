'use client'

import { useEffect, useState, type ReactNode } from 'react'
import { picturesShown } from '../lib/avatar_setting'
import { useAvatarView } from '../lib/avatar_view'
import { remotePicture, type Picture } from '../lib/fed/lookup'
import { PictureOver } from './avatar_picture'
import { Refreshed, useAccountWork } from './loaded'

export function FedPicture({
  picture,
  size,
  children,
}: {
  picture: Picture | null
  size: number
  children: ReactNode
}) {
  const show = picturesShown(useAvatarView())
  return show && picture ? (
    <CheckedPicture picture={picture} size={size}>
      {children}
    </CheckedPicture>
  ) : (
    children
  )
}

function CheckedPicture({
  picture,
  size,
  children,
}: {
  picture: Picture
  size: number
  children: ReactNode
}) {
  const server = 'server' in picture
  const [load] = useAccountWork(
    (account, signal) => remotePicture(account, picture, signal).catch(() => null),
    [picture.host, server, server ? picture.server : picture.username, server && picture.password]
  )
  return (
    <Refreshed load={load} known={null}>
      {blob => (
        <ImageLayer blob={blob} size={size}>
          {children}
        </ImageLayer>
      )}
    </Refreshed>
  )
}

function ImageLayer({
  blob,
  size,
  children,
}: {
  blob: Blob | null
  size: number
  children: ReactNode
}) {
  const [url, setUrl] = useState<{ blob: Blob; src: string } | null>(null)
  useEffect(() => {
    if (!blob) return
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
