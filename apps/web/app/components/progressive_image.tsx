'use client'

import { useEffect, useRef, useState, type ComponentPropsWithoutRef, type RefObject } from 'react'
import { useSlotPlays } from '../lib/motion/use_motion'

type ImageProps = Omit<ComponentPropsWithoutRef<'img'>, 'src' | 'alt'> & {
  alt: string
  imageRef?: RefObject<HTMLImageElement | null>
}

// The full image reserves its space from its dimensions. A local preview can fill the same
// space before the full file has an address or while it loads.
export function ProgressiveImage({
  src,
  placeholder,
  imageRef,
  ...props
}: ImageProps & { src?: string | null; placeholder?: string | null }) {
  if (!src) {
    const { width, height, className } = props
    return placeholder ? (
      <img
        src={placeholder}
        alt=""
        aria-hidden
        data-placeholder
        width={width}
        height={height}
        className={className}
      />
    ) : null
  }
  if (!placeholder) return <img ref={imageRef} src={src} {...props} />
  return <Reveal {...props} imageRef={imageRef} src={src} placeholder={placeholder} />
}

function Reveal({
  src,
  placeholder,
  imageRef,
  onLoad,
  ...props
}: ImageProps & { src: string; placeholder: string }) {
  const local = useRef<HTMLImageElement>(null)
  const image = imageRef ?? local
  const [loaded, setLoaded] = useState<string | null>(null)
  const moves = useSlotPlays('image.reveal')
  useEffect(() => {
    if (image.current?.complete && image.current.naturalWidth > 0) setLoaded(src)
  }, [src, image])

  return (
    <span className="relative inline-block max-w-full overflow-hidden align-top">
      <img
        ref={image}
        src={src}
        {...props}
        onLoad={event => {
          setLoaded(src)
          onLoad?.(event)
        }}
      />
      <img
        src={placeholder}
        alt=""
        aria-hidden
        data-placeholder
        className={`pointer-events-none absolute inset-0 h-full w-full object-fill ${loaded === src ? 'opacity-0' : 'opacity-100'} ${moves ? 'transition-opacity duration-200' : ''}`}
      />
    </span>
  )
}
