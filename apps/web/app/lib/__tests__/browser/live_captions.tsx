import { createRoot } from 'react-dom/client'
import { TranscriptionSettings } from '../../../components/transcription'
import { CallBanner, VoiceDock, VoiceGrid } from '../../../components/voice_grid'
import { client } from '../../client/client'
import { AccountProvider, useStore } from '../../client/react'
import { loadPermissionRules } from '../../perms_load'
import { HostedDm, HostedServer } from '../../place/place'
import { ChannelPermBit as B, type ServerDetail, type ServerSummary } from '../../types'
import { reader } from './reader'

await loadPermissionRules()
const account = client.shown()
const { store, rtc } = account
const hall = HostedServer.open(account, 'hall')
const dm = HostedDm.open(account, 1)
const peer = 'blair'
const users = [reader.username, peer]
const club = { name: 'hall', display_name: 'Hall', is_admin: false } as ServerSummary
const channel = { id: 1, name: 'Town hall', kind: 'voice', my_perms: B.ViewChannels | B.Connect }
const stage = {
  mode: 'stage',
  live: true,
  speakers: [peer],
  hands: [],
  muted: [],
  spotlight: [],
  topic: null,
  event_id: null,
}

// Feed a synthetic remote peer into the real playback and caption paths. Even
// an accidental mic request must be observable and cannot reach a device.
let microphones = 0
Object.defineProperty(navigator, 'mediaDevices', {
  value: Object.assign(new EventTarget(), {
    enumerateDevices: async () => [],
    async getUserMedia() {
      microphones++
      throw new Error('Unexpected microphone request')
    },
  }),
})
let source: AudioContext
let destination: MediaStreamAudioDestinationNode
const captures: AudioContext[] = []
const read = AudioContext.prototype.createMediaStreamSource
AudioContext.prototype.createMediaStreamSource = function (stream) {
  if (stream.getAudioTracks()[0] !== destination.stream.getAudioTracks()[0])
    throw new Error('Captions must borrow the playing remote track')
  captures.push(this)
  return read.call(this, stream)
}
rtc.active = () => !!client.calls.current()
rtc.peer = who =>
  who === peer && destination
    ? {
        stream: destination.stream,
        screen: null,
        camOn: false,
        screenOn: false,
        shareId: null,
        picture: null,
        muted: false,
      }
    : undefined
rtc.remoteStreams = () => [[peer, destination.stream]]

function leave() {
  client.calls.current()?.release()
  store.setState({ call: null, voice: null, voiceUsers: { 1: [peer] } })
}
store.setState(s => ({
  guest: false,
  me: { ...reader, servers: [club] },
  view: { kind: 'channel', server: 'hall', channelId: 1 },
  servers: {
    hall: { ...club, channels: [channel], roles: [], my_perms: 0n } as unknown as ServerDetail,
  },
  voiceUsers: { 1: [peer] },
  voiceStage: { 1: stage },
  selfAudio: { ...s.selfAudio, muted: true },
  discoverChannels: async () => {},
  joinVoice: async (server, channelId) => {
    source ??= new AudioContext()
    destination ??= source.createMediaStreamDestination()
    await source.resume()
    await client.calls.request({ place: hall }, leave)
    store.setState({ voice: { server, channelId }, voiceUsers: { 1: users } })
  },
  leaveVoice: leave,
  hangupCall: leave,
}))

// A deliberately slow recognizer. Deliver the reply even after cancellation
// so that aborting and ignoring late text are tested independently.
const uploads: { form: FormData; signal: AbortSignal; reply: (response: Response) => void }[] = []
const request = window.fetch
window.fetch = (url, options) => {
  if (url !== 'https://captions.test/transcribe') return request(url, options)
  const { body, method, signal, credentials, referrerPolicy, headers } = options ?? {}
  if (
    method !== 'POST' ||
    !(body instanceof FormData) ||
    !signal ||
    credentials !== 'omit' ||
    referrerPolicy !== 'no-referrer' ||
    new Headers(headers).has('Authorization')
  )
    throw new Error('Unexpected transcription request')
  return new Promise<Response>(resolve => uploads.push({ form: body, signal, reply: resolve }))
}

const controls = {
  async call() {
    await client.calls.request({ place: dm }, leave)
    store.setState({
      view: { kind: 'dm', dmId: 1 },
      call: {
        dmId: 1,
        dmUsers: users,
        from: reader.username,
        state: 'active',
        kind: 'rtc',
        video: false,
        since: Math.floor(Date.now() / 1000),
      },
    })
  },
  floor: (on: boolean) =>
    store.setState({ voiceStage: { 1: { ...stage, speakers: on ? [peer] : [] } } }),
  tone(seconds: number) {
    const oscillator = source.createOscillator()
    const level = source.createGain()
    level.gain.value = 0.2
    oscillator.frequency.value = 440
    oscillator.connect(level).connect(destination)
    oscillator.start()
    const end = source.currentTime + seconds
    oscillator.stop(end)
    return end
  },
  state: () => ({
    microphones,
    time: source?.currentTime,
    track: destination?.stream.getAudioTracks()[0]?.readyState,
    captures: captures.map(context => context.state),
    aborted: uploads.map(upload => upload.signal.aborted),
  }),
  async upload(i: number) {
    const { form } = uploads[i]
    const file = form.get('file')
    if (!(file instanceof File)) throw new Error('Missing audio')
    return {
      model: form.get('model'),
      language: form.get('language'),
      name: file.name,
      bytes: Array.from(new Uint8Array(await file.arrayBuffer())),
    }
  },
  reply: (i: number, text: string) => uploads[i].reply(Response.json({ text })),
  close: () => source.close(),
}
declare global {
  interface Window {
    liveCaptions: typeof controls
  }
}
window.liveCaptions = controls

function Conversation() {
  const call = useStore(s => s.call)
  return call ? <VoiceGrid place={dm} /> : <VoiceGrid place={hall} channel="1" />
}

createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AccountProvider session={account}>
    <CallBanner />
    <div className="flex h-dvh">
      <section aria-label="Conversation" className="flex min-w-0 flex-1 flex-col">
        <Conversation />
        <VoiceDock />
      </section>
      <section aria-label="Settings" className="w-96 overflow-auto">
        <TranscriptionSettings />
      </section>
    </div>
  </AccountProvider>
)
