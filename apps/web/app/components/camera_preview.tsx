'use client'

import { useEffect, useId, useRef } from 'react'
import { useStore } from 'zustand'
import type { CameraPreview } from '../lib/camera_preview'
import { claimApp } from '../lib/client/calls'
import { useCallClaim } from '../lib/client/react'
import { useDisplay } from '../lib/display_store'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { TopDialog } from './ui'

export function Preview({ camera }: { camera: CameraPreview }) {
  const prompt = useStore(camera.prompt)
  const mirror = useDisplay(s => s.display.mirrorOwnCamera)
  const title = useId()
  const note = useId()
  const cancel = useRef<HTMLButtonElement>(null)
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
  const dismiss = () => prompt.finish(false)
  return (
    <TopDialog
      labelledBy={title}
      describedBy={note}
      initialFocus={cancel}
      backdrop
      onCancel={dismiss}
    >
      <Stack gap="md">
        <h2 id={title} className="text-lg font-medium">
          Camera preview
        </h2>
        <video
          ref={video}
          autoPlay
          muted
          playsInline
          aria-label="Your camera preview"
          className={`aspect-video max-h-48 w-full rounded-lg bg-black object-contain ${mirror ? '-scale-x-100' : ''}`}
        />
        <p id={note} className="text-sm text-on-surface-variant">
          {prompt.switching
            ? 'Only you can see this preview. Others still see your current camera until you switch.'
            : 'Only you can see this preview. Turn on your camera to let others watch.'}
        </p>
        <Row gap="sm" justify="end" wrap>
          <Button ref={cancel} variant="text" onClick={dismiss}>
            Cancel
          </Button>
          <Button variant="filled" onClick={() => prompt.finish(true)}>
            {prompt.switching ? 'Switch camera' : 'Turn on camera'}
          </Button>
        </Row>
      </Stack>
    </TopDialog>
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
