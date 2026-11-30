'use client'

import { useEffect, useRef, useState, type RefObject } from 'react'
import { gifPlays } from '../lib/display'
import { useDisplay } from '../lib/display_store'
import { useMotionAllowed } from '../lib/motion/use_motion'

// Whether an animated picture plays here now, with the handlers that tell it the pointer is
// over it.
export function useGifPlays(animated: boolean) {
  const motion = useMotionAllowed()
  const mode = useDisplay(s => s.display.gifs)
  const [pointed, setPointed] = useState(false)
  return {
    plays: gifPlays(animated, motion, mode, pointed),
    point: {
      onPointerEnter: () => setPointed(true),
      onPointerLeave: () => setPointed(false),
    },
  }
}

// The first frame of the picture `img` draws, over it, while `shown`: the picture underneath is
// hidden by its owner. Sits in the picture's positioned box and takes its size.
export function StillFrame({
  img,
  shown,
  look,
}: {
  img: RefObject<HTMLImageElement | null>
  shown: boolean
  look: string
}) {
  const canvas = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const from = img.current
    const to = canvas.current
    if (!shown || !from || !to) return
    const draw = () => {
      if (from.naturalWidth === 0) return
      to.width = from.naturalWidth
      to.height = from.naturalHeight
      to.getContext('2d')?.drawImage(from, 0, 0)
    }
    if (from.complete) draw()
    from.addEventListener('load', draw)
    return () => from.removeEventListener('load', draw)
  }, [img, shown])
  if (!shown) return null
  return (
    <canvas
      ref={canvas}
      aria-hidden
      data-still
      className={`pointer-events-none absolute inset-0 size-full ${look}`}
    />
  )
}
