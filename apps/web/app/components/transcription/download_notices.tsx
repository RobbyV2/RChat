'use client'

import { Download } from 'lucide-react'
import { useEffect } from 'react'
import { useLive } from '../../lib/place/react'
import { modelDownloads } from '../../lib/transcription/download'
import { LOCAL_MODELS } from '../../lib/transcription/local_models'
import { ProgressToast } from '../progress_toast'
import { useToastReader } from '../toast_region'

export function ModelDownloadNotices() {
  const jobs = useLive(modelDownloads.jobs)
  const { reconcile } = useToastReader()
  const visible = jobs.filter(job => !job.hidden)
  useEffect(reconcile, [visible.length, reconcile])
  return visible.map(job => (
    <ProgressToast
      key={job.model}
      icon={Download}
      label="Downloading Whisper"
      detail={LOCAL_MODELS.find(m => m.id === job.model)!.label}
      percent={job.percent}
      highlight={job.highlight}
      dismiss={job.dismiss}
      cancel={{ label: 'Cancel download', run: job.cancel }}
      data={{ 'data-model-download': job.model }}
    />
  ))
}
