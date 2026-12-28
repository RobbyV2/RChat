import { createRoot } from 'react-dom/client'
import { Composer } from '../../../components/composer'
import { ContextMenu } from '../../../components/context_menu'
import { MediaAttachment } from '../../../components/markdown_message'
import { registerAppActions } from '../../actions'
import { client } from '../../client/client'
import { P2pProvider } from '../../client/p2p_react'
import { AccountProvider, useStore } from '../../client/react'
import { loadPermissionRules } from '../../perms_load'
import { cell } from '../../place/live'
import { useLive } from '../../place/react'
import { matchesMedia, photoProblem } from '../../profile_posts/photo'
import { PREVIEW_MAX } from '../../sniff'
import { transcriptionOptions } from '../../transcription'
import type { DmSummary } from '../../types'
import { reader } from './reader'

// Only the microphone is synthetic. Exercise the browser's real encoder,
// decoder, duration, seek and playback events. Never connect to a speaker.
const tracks: MediaStreamTrack[] = []
const permission = Promise.withResolvers<void>()
let context: AudioContext
let starts = 0
let denied = false
let chunks: Blob[] = []
if (typeof MediaRecorder === 'function') {
  const start = MediaRecorder.prototype.start
  MediaRecorder.prototype.start = function (timeslice) {
    starts++
    const parts: Blob[] = []
    chunks = parts
    this.addEventListener('dataavailable', event => parts.push(event.data))
    start.call(this, timeslice)
  }
}
Object.defineProperty(navigator, 'mediaDevices', {
  value: {
    async getUserMedia(request: MediaStreamConstraints) {
      if (!request.audio || request.video) throw new Error('Expected only a microphone')
      if (denied) throw new DOMException('Permission denied', 'NotAllowedError')
      context ??= new AudioContext()
      const destination = context.createMediaStreamDestination()
      const oscillator = context.createOscillator()
      const gain = context.createGain()
      gain.gain.value = 0.2
      oscillator.connect(gain).connect(destination)
      oscillator.start()
      tracks.push(...destination.stream.getAudioTracks())
      await context.resume()
      await permission.promise
      return destination.stream
    },
  },
})

await loadPermissionRules()
registerAppActions()
const account = client.shown()
const dm = (id: number, username: string): DmSummary => ({
  id,
  other: { ...reader, username, display_name: username },
  is_self: false,
  friend: true,
  closed: false,
  last_message_at: null,
  last_message_id: null,
  seal: { on: false, forced: false, own: false, server_forced: false },
})
const sent: [number, string][] = []
const delivered = cell<File | null>(null)
account.store.setState(s => ({
  guest: false,
  me: reader,
  dms: [dm(1, 'alice'), dm(2, 'bob')],
  view: { kind: 'dm', dmId: 1 },
  settings: { ...s.settings, asset_uploads: true, p2p_attachments: false, asset_previews: true },
  noteTyping: () => {},
  loadScheduled: async () => {},
  sendMessage: text => {
    const { view, pending, uploadFile } = account.store.getState()
    if (view?.kind !== 'dm') throw new Error('Expected a DM')
    sent.push([view.dmId, text])
    const key = 'd' + view.dmId
    delivered.set(pending[key]?.file ?? null)
    uploadFile(key, null)
  },
}))

// Delay the first read past Cancel. A late response must never start playback.
let reads = 0
const download = Promise.withResolvers<void>()
let firstRead: AbortSignal | undefined
account.api.mediaBlob = async (id, _, signal, max) => {
  const file = delivered.get()
  if (id !== 'fixture' || !file || !signal || max !== PREVIEW_MAX) throw new Error('Invalid read')
  if (++reads === 1) {
    firstRead = signal
    await download.promise
  }
  return file
}

// Playwright's WebKit port drops file bodies from intercepted multipart
// requests. Inspect the form here before the in-memory route handles it.
const endpoint = location.origin + '/fixture/transcribe'
const request = window.fetch
let form: FormData | undefined
window.fetch = (url, options) => {
  if (url === endpoint && options?.body instanceof FormData) form = options.body
  return request(url, options)
}

function Received() {
  const file = useLive(delivered)
  const view = useStore(s => s.view)
  if (!file || view?.kind !== 'dm' || view.dmId !== 1) return null
  return (
    <MediaAttachment
      own={false}
      postedAt={1}
      media={{
        id: 'fixture',
        kind: 'server',
        filename: file.name,
        size: file.size,
        mime: file.type,
        alt: null,
        expires_at: null,
        hoster: null,
        placeholder: null,
        removed: false,
        removed_by_author: false,
        sha256: null,
        spoiler: false,
      }}
    />
  )
}

const controls = {
  grant: permission.resolve,
  deny: (value: boolean) => {
    denied = value
  },
  release: download.resolve,
  stop: () => context?.close(),
  visit: (dmId: number) => account.store.setState({ view: { kind: 'dm', dmId } }),
  capture: () => ({ starts, tracks: tracks.map(track => track.readyState) }),
  raw: async () => ({
    type: chunks.map(chunk => chunk.type),
    bytes: Array.from(new Uint8Array(await new Blob(chunks).arrayBuffer())),
  }),
  state: () => ({
    sent,
    reads,
    cancelled: firstRead?.aborted,
    drafts: Object.keys(account.store.getState().pending),
  }),
  async sample() {
    const file = account.store.getState().pending.d1!.file
    const bytes = new Uint8Array(await file.arrayBuffer())
    return {
      name: file.name,
      type: file.type,
      matches: matchesMedia(bytes, file.type),
      problem: photoProblem(file, 'hosted', PREVIEW_MAX),
      bytes: Array.from(bytes),
    }
  },
  async upload() {
    const file = form?.get('file')
    if (!(file instanceof File)) throw new Error('Missing transcription audio')
    return {
      name: file.name,
      model: form?.get('model'),
      bytes: Array.from(new Uint8Array(await file.arrayBuffer())),
    }
  },
  remote: () =>
    transcriptionOptions(account).save({
      provider: 'remote',
      endpoint,
      endpointModel: 'fixture-only',
    }),
}
declare global {
  interface Window {
    voiceNotes: typeof controls
  }
}
window.voiceNotes = controls

createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AccountProvider session={account}>
    <P2pProvider identity={null}>
      <Received />
      <Composer />
      <ContextMenu />
    </P2pProvider>
  </AccountProvider>
)
