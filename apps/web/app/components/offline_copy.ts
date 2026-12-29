import { fmtSize, plural } from '../lib/bytes'
import { handleName, labelWith, serverCalled, type NameLabeller } from '../lib/names'
import type { Destination, Download, Edition } from '../lib/offline/download'
import type { Downloader } from '../lib/offline/downloader'
import { policyOf } from '../lib/policy'
import type { RChatState } from '../lib/store_types'
import { savedCount } from './room/downloaded_room_events'

export function copyName(say: NameLabeller, target: Destination) {
  return target.server
    ? labelWith`${say(serverCalled(target.server))} · #${say.covered(target.label, 'Channel')}`
    : labelWith`@${say(handleName(target.label))}`
}

// The store accounts for file bytes separately. Both editions occupy space until
// a refresh finishes, but the reader continues to show the previous saved edition.
const editionBytes = (copy: Edition | null) => (copy?.bytes ?? 0) + (copy?.files ?? 0)
export const downloadBytes = (d: Download) => editionBytes(d.saved) + editionBytes(d.pending)
export const fileBytes = (d: Download) => (d.saved?.files ?? 0) + (d.pending?.files ?? 0)
export const hasContent = (copy: Edition) => !!copy.schedule || copy.held > 0
export const running = (state: string | null) => state === 'Downloading' || state === 'Queued'

function copySummary(copy: Edition) {
  return [
    savedCount(copy),
    fmtSize(editionBytes(copy)),
    copy.files && `${fmtSize(copy.files)} in files`,
    copy.omitted && `${plural(copy.omitted, 'message')} skipped`,
    copy.missing && `${plural(copy.missing, 'file')} skipped`,
  ]
    .filter(Boolean)
    .join(' · ')
}

export function downloadSummary(
  d: Download,
  state: string | null,
  accessible = true,
  schedule = false
) {
  if (d.denied) return `Access lost · ${fmtSize(downloadBytes(d))} on this device`
  const { saved, pending } = d
  const lines: string[] = []
  if (pending) {
    const progress = schedule || saved?.schedule ? 'Room schedule' : copySummary(pending)
    const status = state === 'Interrupted. Resume to try again.' ? 'Interrupted' : state
    lines.push(`${saved ? 'Update · ' : ''}${status ?? 'Paused'} · ${progress}`)
  }
  if (saved) {
    const available = !hasContent(saved)
      ? 'No messages saved'
      : accessible
        ? 'Available offline'
        : 'Saved on device'
    lines.push(`${available} · ${copySummary(saved)}`)
  }
  // Keep an in-progress refresh separate from the copy the reader can still open.
  return lines.join('\n')
}

// A group download must never silently replace a saved copy or restart a
// revoked one. Resuming an unfinished copy preserves its original file limit.
export function groupPlan(
  targets: Destination[],
  rows: Download[],
  state: (scope: Download['scope']) => string | null
) {
  const existing = new Map(rows.map(row => [row.scope, row]))
  let resume = 0
  const queue = targets.filter(target => {
    const row = existing.get(target.scope)
    if (running(state(target.scope))) return false
    if (!row) return true
    if (!row.pending || row.denied || row.server !== target.server) return false
    resume++
    return true
  })
  return { queue, resume, unchanged: targets.length - queue.length }
}

export function downloadBlock(state: RChatState) {
  if (state.policyPending) return 'Checking download permissions…'
  if (policyOf(state)?.values.bulk === false)
    return 'New downloads are off for your account. You can still remove saved copies.'
  if (!state.instance?.features.bulk || !state.settings.bulk)
    return 'New downloads are disabled. You can still remove saved copies.'
  return null
}

// Stop also covers an entry being written to storage, before it has a row
// or an abortable job in the downloader. Keep completed work for resuming.
export async function queueDownloads(
  downloads: Pick<Downloader, 'enqueue' | 'pause' | 'available'>,
  state: () => RChatState,
  targets: Destination[],
  limit: number,
  signal: AbortSignal
) {
  for (const target of targets) {
    if (signal.aborted) return
    const s = state()
    if (
      s.guest ||
      s.streamer ||
      s.signedOut ||
      s.authExpired ||
      downloadBlock(s) ||
      !downloads.available(target.server)
    )
      throw new Error('Downloads are no longer available here.')
    await downloads.enqueue([target], limit, true)
    if (signal.aborted) downloads.pause(target.scope)
  }
}
