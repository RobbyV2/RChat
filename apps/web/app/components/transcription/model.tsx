'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { fmtSize } from '../../lib/bytes'
import { useAccount, useStore } from '../../lib/client/react'
import { useLive } from '../../lib/place/react'
import { modelDownloads } from '../../lib/transcription/download'
import {
  LOCAL_MODELS,
  hasLocalModel,
  modelRevision,
  transcriptionOptions,
} from '../../lib/transcription'
import { Note } from '../ui'

const names =
  typeof Intl.DisplayNames === 'function'
    ? new Intl.DisplayNames(['en'], { type: 'language' })
    : null
export const languageName = (code: string) => names?.of(code) || code

export function DownloadNote() {
  return (
    <Note>
      RChat downloads the model from Hugging Face and stores it on this device. First use also loads
      about 16 MB of software from RChat.
    </Note>
  )
}

export function useOptions() {
  const account = useAccount()
  useStore(s => s.me?.username)
  const options = transcriptionOptions(account)
  return { account, options, plan: useLive(options.state) }
}

// Progress ticks only redraw the notification.
export function useDownloading(model: string) {
  const active = () => modelDownloads.active(model)
  return useSyncExternalStore(modelDownloads.jobs.subscribe, active, active)
}

export function useInstalled(model: string | null) {
  const [checked, setChecked] = useState<{ model: string; ready: boolean }>()
  useEffect(() => {
    if (!model) {
      setChecked(undefined)
      return
    }
    let current = 0
    const check = () => {
      const id = ++current
      void hasLocalModel(model)
        .catch(() => false)
        .then(ready => {
          if (current === id) setChecked({ model, ready })
        })
    }
    check()
    const off = modelRevision.subscribe(() => {
      if (modelRevision.get()?.model === model) check()
    })
    return () => {
      current++
      off()
    }
  }, [model])
  return checked?.model === model ? checked.ready : null
}

export function modelName(id: string, size = false) {
  const model = LOCAL_MODELS.find(m => m.id === id)!
  return size ? model.label + ' · ' + fmtSize(model.bytes) : model.label
}

export function Progress({ label, fraction }: { label: string; fraction?: number }) {
  return (
    <>
      <p role="status" className="text-sm">
        {label}
      </p>
      <progress aria-label={label} value={fraction} max={1} className="w-full accent-primary" />
    </>
  )
}
