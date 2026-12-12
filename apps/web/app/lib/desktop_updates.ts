import { fmtSize } from './bytes'
import { choice, int, merged, obj, str, tagged, type Infer } from './schema'

const limit = 512 * 1024 * 1024
const count = int({ min: 0 })
const status = obj({
  token: count,
  revision: count,
  checkedAt: int({ min: 0, max: 8_640_000_000_000 }).nullable(),
  channel: choice('stable', 'weekly'),
})
const version = str({ min: 1, max: 96 }).refine(
  v => /^\d+\.\d+\.\d+(?:-weekly\.\d{8})?$/.test(v),
  'a release version'
)
const offer = obj({
  version,
  tag: str({ min: 1, max: 96 }).refine(
    t => /^(?:\d+\.\d+\.\d+|weekly-\d{4}-\d\d-\d\d)$/.test(t),
    'a release tag'
  ),
})
const message = str({ min: 1, max: 256 })
const error = message.nullable()
const phase = tagged('phase', {
  unavailable: obj({ reason: message }),
  idle: obj({ error }),
  checking: obj({}),
  current: obj({}),
  available: obj({ offer, error }),
  downloading: obj({
    offer,
    received: int({ min: 0, max: limit }),
    total: int({ min: 1, max: limit }).nullable(),
  }).refine(p => p.total === null || p.received <= p.total, 'download progress'),
  verifying: obj({ offer }),
  ready: obj({ offer, error }),
  confirming: obj({ offer }),
  installing: obj({ offer }),
})

export type UpdateStatus = Infer<typeof status> & Infer<typeof phase>
export type UpdateAction = 'check' | 'download' | 'cancel' | 'install' | 'discard'

export const updateStatus = merged<UpdateStatus>(status, phase)
export const latestUpdate = (current: UpdateStatus, incoming: UpdateStatus) =>
  incoming.revision > current.revision ? incoming : current

export const releaseNotes = ({ tag }: Infer<typeof offer>) =>
  `https://github.com/RobbyV2/RChat/releases/tag/${tag}`

export function downloadProgress({
  received,
  total,
}: Extract<UpdateStatus, { phase: 'downloading' }>) {
  if (!total) return { percent: null, text: `${fmtSize(received)} downloaded` }
  const percent = Math.floor((received * 100) / total)
  return { percent, text: `${fmtSize(received)} of ${fmtSize(total)} (${percent}%)` }
}

type Choice =
  | { title: string; action: UpdateAction; label: string }
  | { title: string; action?: never; label?: never }

export function titleBarUpdate(state: UpdateStatus) {
  switch (state.phase) {
    case 'available':
      return state.error ? 'retry' : 'download'
    case 'downloading':
      return 'progress'
    case 'verifying':
      return 'verify'
    case 'ready':
      return state.error ? 'retry' : 'restart'
    default:
      return null
  }
}

export function updateChoice(state: UpdateStatus): Choice {
  switch (state.phase) {
    case 'unavailable':
      return { title: 'Updates unavailable in this build' }
    case 'idle':
      return {
        title: state.error ? 'Update interrupted' : 'Check for a newer version',
        label: state.error ? 'Check again' : 'Check for updates',
        action: 'check',
      }
    case 'checking':
      return { title: 'Checking for updates…' }
    case 'current':
      return { title: 'No newer version on this channel', action: 'check', label: 'Check again' }
    case 'available':
      return {
        title: `Version ${state.offer.version} is available`,
        label: state.error ? 'Retry download' : 'Download',
        action: 'download',
      }
    case 'downloading':
      return { title: `Downloading ${state.offer.version}`, action: 'cancel', label: 'Cancel' }
    case 'verifying':
      return { title: 'Verifying the signature…' }
    case 'ready':
      return {
        title: `Version ${state.offer.version} verified`,
        label: state.error ? 'Retry installation' : 'Install and restart',
        action: 'install',
      }
    case 'confirming':
      return { title: 'Confirm the restart to install the update' }
    case 'installing':
      return { title: `Installing ${state.offer.version}…` }
  }
}
