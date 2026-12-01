'use client'

import { useEffect, useRef } from 'react'
import { useStore } from 'zustand'
import type { CameraPreview } from '../lib/camera_preview'
import { claimApp } from '../lib/client/calls'
import { useCallClaim } from '../lib/client/react'
import { useDisplay } from '../lib/display_store'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { Dialog } from './ui'

function Preview({ camera }: { camera: CameraPreview }) {
  const prompt = useStore(camera.prompt)
  const mirror = useDisplay(s => s.display.mirrorOwnCamera)
  const video = useRef<HTMLVideoElement>(null)
  useEffect(() => {
    const element = video.current
    if (!element || !prompt) return
    element.srcObject = new MediaStream([prompt.track])
    return () => {
      element.srcObject = null
    }
  }, [prompt])
  if (!prompt) return null
  return (
    <Dialog title="Camera preview" size="sm" layer="confirm" onClose={() => prompt.finish(false)}>
      <Stack gap="md">
        <video
          ref={video}
          autoPlay
          muted
          playsInline
          aria-label="Your camera preview"
          className={`aspect-video max-h-48 w-full rounded-lg bg-black object-contain ${mirror ? '-scale-x-100' : ''}`}
        />
        <p className="text-sm text-on-surface-variant">
          Only you can see this preview. Turn on your camera to let others watch.
        </p>
        <Row gap="sm" justify="end" wrap>
          <Button variant="text" onClick={() => prompt.finish(false)}>
            Cancel
          </Button>
          <Button variant="filled" onClick={() => prompt.finish(true)}>
            Turn on camera
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

export function CallCameraPreview() {
  const claim = useCallClaim()
  if (!claim) return null
  const identity = claimApp(claim)
  if (identity) return <Preview camera={identity.callRtc.cameraPreview} />
  return (
    <>
      <Preview camera={claim.account.rtc.cameraPreview} />
      <Preview camera={claim.account.files.cameraPreview} />
    </>
  )
}
