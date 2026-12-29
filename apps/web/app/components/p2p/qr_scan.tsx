'use client'

import { Button } from '../controls'
import { ActionGrid, Stack } from '../layout'
import { useEffect, useRef, useState } from 'react'
import { Camera, ImageUp } from 'lucide-react'
import { scanner } from '../../lib/platform'
import { time } from '../../lib/platform/time'

const FRAME_MS = 250
const MAX_SIDE = 1024

const pixels = (source: CanvasImageSource, w: number, h: number) => {
  const scale = Math.min(1, MAX_SIDE / Math.max(w, h))
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(w * scale))
  canvas.height = Math.max(1, Math.round(h * scale))
  const ctx = canvas.getContext('2d', { willReadFrequently: true })
  if (!ctx) return null
  ctx.drawImage(source, 0, 0, canvas.width, canvas.height)
  return ctx.getImageData(0, 0, canvas.width, canvas.height)
}

// Scans a QR code with the camera, or from a picture. Pasting stays the fallback in the dialogs
// that use this.
export function QrScan({ onCode, label }: { onCode: (text: string) => void; label: string }) {
  const video = useRef<HTMLVideoElement>(null)
  const file = useRef<HTMLInputElement>(null)
  const [stream, setStream] = useState<MediaStream | null>(null)
  const [note, setNote] = useState<string | null>(null)
  const done = useRef(onCode)
  const mounted = useRef(true)
  useEffect(() => {
    done.current = onCode
  })
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])

  useEffect(() => {
    if (!stream) return
    const el = video.current
    if (el) {
      el.srcObject = stream
      void el.play().catch(() => {})
    }
    let busy = false
    const timer = time().every(FRAME_MS, () => {
      const v = video.current
      if (busy || !v || v.readyState < 2) return
      const image = pixels(v, v.videoWidth, v.videoHeight)
      if (!image) return
      busy = true
      void scanner()
        .decode(image)
        .then(text => {
          if (!text) return
          setStream(null)
          done.current(text)
        })
        .finally(() => {
          busy = false
        })
    })
    return () => {
      timer()
      stream.getTracks().forEach(t => t.stop())
    }
  }, [stream])

  const start = async () => {
    setNote(null)
    try {
      const media = await navigator.mediaDevices.getUserMedia({
        video: { facingMode: 'environment' },
        audio: false,
      })
      // Closed while the browser asked for the camera: let it go at once.
      if (!mounted.current) return media.getTracks().forEach(t => t.stop())
      setStream(media)
    } catch {
      setNote('No camera available. Pick a picture or paste the code instead.')
    }
  }

  const fromFile = async (f: File | undefined) => {
    if (!f) return
    setNote(null)
    try {
      const bmp = await createImageBitmap(f)
      const image = pixels(bmp, bmp.width, bmp.height)
      bmp.close()
      const text = image ? await scanner().decode(image) : null
      if (text) onCode(text)
      else setNote('No QR code found in that picture')
    } catch {
      setNote("Couldn't read that picture")
    }
  }

  return (
    <Stack gap="sm">
      {stream ? (
        <Stack gap="sm" align="center">
          <video
            ref={video}
            muted
            playsInline
            aria-label={label}
            className="aspect-square w-full max-w-72 rounded-2xl bg-black object-cover"
          />
          <Button onClick={() => setStream(null)}>Stop camera</Button>
        </Stack>
      ) : (
        <>
          <ActionGrid label="Scan a QR code">
            {scanner().canUseCamera() && (
              <Button icon={Camera} onClick={() => void start()}>
                Scan with camera
              </Button>
            )}
            <Button icon={ImageUp} onClick={() => file.current?.click()}>
              Scan a picture
            </Button>
          </ActionGrid>
          <input
            ref={file}
            type="file"
            accept="image/*"
            aria-label="Picture of a QR code"
            className="hidden"
            onChange={e => {
              void fromFile(e.target.files?.[0])
              e.target.value = ''
            }}
          />
        </>
      )}
      {note && <p className="text-xs text-on-surface-variant">{note}</p>}
    </Stack>
  )
}
