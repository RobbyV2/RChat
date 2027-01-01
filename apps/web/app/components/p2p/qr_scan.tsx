'use client'

import { Button } from '../controls'
import { ActionGrid, Stack } from '../layout'
import { useLayoutEffect, useRef, useState } from 'react'
import { Camera, ImageUp } from 'lucide-react'
import { scanner } from '../../lib/platform'
import { scanCamera, scanPicture } from '../../lib/qr_scan'

// Scans a QR code with the camera, or from a picture. Pasting stays the fallback in the dialogs
// that use this.
export function QrScan({ onCode, label }: { onCode: (text: string) => void; label: string }) {
  const video = useRef<HTMLVideoElement>(null)
  const file = useRef<HTMLInputElement>(null)
  const [camera, setCamera] = useState(false)
  const [note, setNote] = useState<string | null>(null)
  const done = useRef(onCode)
  const picture = useRef<AbortController | null>(null)
  useLayoutEffect(() => {
    done.current = onCode
  })
  useLayoutEffect(() => () => picture.current?.abort(), [])
  useLayoutEffect(() => {
    if (!camera || !video.current) return
    return scanCamera(video.current, code => {
      setCamera(false)
      if (code) done.current(code)
      else setNote('Camera scan failed. Pick a picture or paste the code instead.')
    })
  }, [camera])

  const start = () => {
    picture.current?.abort()
    setNote(null)
    setCamera(true)
  }

  const fromFile = async (f: File | undefined) => {
    if (!f) return
    picture.current?.abort()
    const next = new AbortController()
    picture.current = next
    setNote(null)
    try {
      const text = await scanPicture(f, next.signal)
      if (next.signal.aborted) return
      if (text) done.current(text)
      else setNote('No QR code found in that picture')
    } catch {
      if (!next.signal.aborted) setNote("Couldn't read that picture")
    }
  }

  return (
    <Stack gap="sm">
      {camera ? (
        <Stack gap="sm" align="center">
          <video
            ref={video}
            muted
            playsInline
            aria-label={label}
            className="aspect-square w-full max-w-72 rounded-2xl bg-black object-cover"
          />
          <Button onClick={() => setCamera(false)}>Stop camera</Button>
        </Stack>
      ) : (
        <>
          <ActionGrid label="Scan a QR code">
            {scanner().canUseCamera() && (
              <Button icon={Camera} onClick={start}>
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
