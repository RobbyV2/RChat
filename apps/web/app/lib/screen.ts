import { nativeAudio, phoneScreen, streaming } from './platform'
import { mediaHardware } from './platform/media_devices'
import { mediaError } from './rules'
import {
  DEFAULT_SHARE_CAPS,
  DEFAULT_SHARE_OPTIONS,
  shareFrom,
  shareTarget,
  type ShareFrom,
  type ShareTarget,
} from './screen_options'

// Screen capture shared by the hub-relayed and the P2P call paths.

export async function captureCamera(video: true | MediaTrackConstraints) {
  const stream = await mediaHardware.capture({ video }).catch((e: unknown) => {
    throw mediaError(e, 'camera', 'turn on video', video !== true && !!video.deviceId)
  })
  const camera = stream.getVideoTracks()[0]
  for (const track of stream.getTracks()) if (track !== camera) track.stop()
  if (!camera) throw new Error('No camera available')
  return camera
}

// The picture a capture is kept under.
const videoLimits = (target: ShareTarget): MediaTrackConstraints => ({
  width: { max: target.width },
  height: { max: target.height },
  frameRate: { ideal: target.fps, max: target.fps },
})

export interface ScreenCapture {
  video: MediaStreamTrack
  audio: MediaStreamTrack | null
  // System audio was left out by the echo rule below, so the sharer is told.
  audioNote: boolean
  // Ends what the device does for the share; the capture's end does it too.
  release: () => void
}

// What a call reads of this device's share setting: the picture and budget of a share started
// now, whether its audio is asked for, and when either changes.
export interface ShareSource {
  // What a share started now captures.
  from(): ShareFrom
  target(): ShareTarget
  audio(): boolean
  // Whether people in the call who are not watching may get a still picture of the share.
  preview(): boolean
  subscribe(changed: () => void): () => void
}

// A share with the default quality that never changes, for calls that start no share of their
// own (a guest's seat).
export const PLAIN_SHARE: ShareSource = {
  from: () => shareFrom(DEFAULT_SHARE_OPTIONS),
  target: () => shareTarget(DEFAULT_SHARE_OPTIONS, DEFAULT_SHARE_CAPS),
  audio: () => DEFAULT_SHARE_OPTIONS.audio,
  preview: () => DEFAULT_SHARE_OPTIONS.preview,
  subscribe: () => () => {},
}

export function stopScreen(capture: ScreenCapture) {
  capture.video.stop()
  capture.audio?.stop()
  capture.release()
}

// Keeps the stream object a peer is shown with and swaps its tracks, so the
// media elements playing it carry on.
export function syncStream(stream: MediaStream | null, tracks: (MediaStreamTrack | null)[]) {
  const wanted = tracks.filter((t): t is MediaStreamTrack => t !== null)
  if (!stream) return new MediaStream(wanted)
  for (const t of stream.getTracks()) if (!wanted.includes(t)) stream.removeTrack(t)
  for (const t of wanted) if (!stream.getTracks().includes(t)) stream.addTrack(t)
  return stream
}

const canDisplay = () =>
  typeof navigator !== 'undefined' && typeof navigator.mediaDevices?.getDisplayMedia === 'function'

export const canShareScreen = () => canDisplay() || phoneScreen().available()

const cancelled = (e: unknown) =>
  typeof e === 'object' &&
  e !== null &&
  'name' in e &&
  (e.name === 'NotAllowedError' || e.name === 'AbortError')

// Asks the browser to leave this page's own playback, the other people in
// the call, out of a tab or system audio capture, so listeners never hear
// themselves back. Members a browser doesn't know are ignored.
const SCREEN_AUDIO = { restrictOwnAudio: true, suppressLocalAudioPlayback: false }

type Settings = MediaTrackSettings & { restrictOwnAudio?: boolean; displaySurface?: string }
const settings = (t: MediaStreamTrack): Settings =>
  typeof t.getSettings === 'function' ? (t.getSettings() as Settings) : {}

export interface ShareAudioFacts {
  // The video's displaySurface: 'browser' for a tab, 'window', 'monitor'.
  surface: string | undefined
  // The capture came with an audio track.
  audio: boolean
  // That track confirms restrictOwnAudio in its settings.
  restricted: boolean
  // The browser lists restrictOwnAudio among its supported constraints.
  canRestrict: boolean
}

// What the sharer is told when the system's audio was left out of a share.
export const AUDIO_LEFT_OUT = 'System audio was left out to prevent an echo'

// Tells if the share audio is sent, and if the sharer gets a note that system audio is not
// sent. Any capture other than a tab can carry all system output, our playback of the call
// included. If the browser does not confirm that it left our playback out, the audio would echo
// the call to all, so we drop it. A tab is never ours (selfBrowserSurface: 'exclude'), so tab
// audio is always kept. A full screen without audio, on a browser that cannot leave our playback
// out, also gets the note.
export function shareAudio(f: ShareAudioFacts): { keep: boolean; note: boolean } {
  if (f.audio) {
    const keep = f.restricted || f.surface === 'browser'
    return { keep, note: !keep }
  }
  return { keep: false, note: f.surface === 'monitor' && !f.canRestrict }
}

async function restricts(audio: MediaStreamTrack) {
  if (settings(audio).restrictOwnAudio === true) return true
  try {
    await audio.applyConstraints({ restrictOwnAudio: true } as MediaTrackConstraints)
  } catch {
    // Not supported here.
  }
  return settings(audio).restrictOwnAudio === true
}

type Supported = MediaTrackSupportedConstraints & {
  restrictOwnAudio?: boolean
  suppressLocalAudioPlayback?: boolean
}

const supported = (): Supported => {
  try {
    return (navigator.mediaDevices.getSupportedConstraints?.() as Supported | undefined) ?? {}
  } catch {
    return {}
  }
}

const canRestrict = () => supported().restrictOwnAudio === true

// Whether this browser can hand over a tab's or the system's audio with a capture at all: the
// ones that can name the display audio constraints among those they support.
export const canShareAudio = () => {
  if (!canDisplay()) return false
  const { system, apps } = nativeAudio().offer()
  if (apps !== null) return apps.length > 0
  if (system) return true
  const known = supported()
  return known.restrictOwnAudio === true || known.suppressLocalAudioPlayback === true
}

// The content hint and picture limits of `target` on a running capture.
export async function retuneCapture(capture: ScreenCapture, target: ShareTarget) {
  if ('contentHint' in capture.video) capture.video.contentHint = target.hint
  if (typeof capture.video.applyConstraints !== 'function') return
  try {
    await capture.video.applyConstraints(videoLimits(target))
  } catch {
    // The capture keeps the picture it has.
  }
}

// Asks for a screen, window or tab kept under `target`, with its audio when `withAudio` and the
// browser offers it; `from` says which the system's picker offers first, or names a capture
// device to share instead. The picker lets the sharer move to another tab or window without
// stopping. Older browsers that reject the richer options get a plain request. Resolves to null
// when the user closes the picker.
export async function captureScreen(
  target: ShareTarget,
  withAudio: boolean,
  from: ShareFrom = { kind: 'screen' }
): Promise<ScreenCapture | null> {
  if (from.kind === 'device') return captureDevice(target, from.id)
  if (!canDisplay()) return capturePhone(target)
  const md = navigator.mediaDevices
  // The desktop app's own capture of the computer's sound takes the place of the webview's.
  const adapter = nativeAudio()
  const offer = adapter.offer()
  const app = from.audioApp ?? null
  const native = withAudio && (offer.system || app !== null)
  const ask = withAudio && !native && offer.apps === null
  let media: MediaStream
  try {
    media = await md
      .getDisplayMedia({
        video: videoLimits(target),
        audio: ask ? SCREEN_AUDIO : false,
        systemAudio: ask ? 'include' : 'exclude',
        displaySurface: from.kind === 'window' ? 'window' : 'monitor',
        selfBrowserSurface: 'exclude',
        surfaceSwitching: 'include',
        monitorTypeSurfaces: 'include',
      } as DisplayMediaStreamOptions)
      .catch((e: unknown) => {
        if (e instanceof TypeError) return md.getDisplayMedia({ video: true })
        throw e
      })
  } catch (e) {
    if (cancelled(e)) return null
    throw e
  }
  const video = media.getVideoTracks()[0]
  if (!video) {
    for (const t of media.getTracks()) t.stop()
    return null
  }
  if ('contentHint' in video) video.contentHint = target.hint
  let audio: MediaStreamTrack | null = media.getAudioTracks()[0] ?? null
  const surface = settings(video).displaySurface
  const restricted = audio !== null && surface !== 'browser' && (await restricts(audio))
  const plan = ask
    ? shareAudio({ surface, audio: audio !== null, restricted, canRestrict: canRestrict() })
    : { keep: false, note: false }
  if (audio && !plan.keep) {
    audio.stop()
    audio = null
  }
  const own = native ? await adapter.start(app).catch(() => null) : null
  if (video.readyState === 'ended') {
    own?.stop()
    audio?.stop()
    return null
  }
  if (own) audio = own.track
  if (audio && 'contentHint' in audio) audio.contentHint = 'music'
  const hold = streaming().hold(surface === 'monitor')
  let released = false
  const release = () => {
    if (released) return
    released = true
    hold()
    own?.stop()
  }
  video.addEventListener('ended', release, { once: true })
  return { video, audio, audioNote: plan.note || (native && !own), release }
}

// The phone's own screen, mirrored by the app; it has no sound.
async function capturePhone(target: ShareTarget): Promise<ScreenCapture | null> {
  const got = await phoneScreen().capture(target.height, target.fps)
  if (!got) return null
  const video = got.track
  if ('contentHint' in video) video.contentHint = target.hint
  const hold = streaming().hold(false)
  const release = () => {
    hold()
    got.stop()
  }
  video.addEventListener('ended', release, { once: true })
  return { video, audio: null, audioNote: false, release }
}

// A capture device's picture under `target`, as a share; its sound is not shared.
async function captureDevice(target: ShareTarget, id: string | null): Promise<ScreenCapture> {
  const limits = videoLimits(target)
  const stream = await navigator.mediaDevices
    .getUserMedia({ video: id ? { ...limits, deviceId: { exact: id } } : limits, audio: false })
    .catch((e: unknown) => {
      throw mediaError(e, 'camera', 'share a capture device')
    })
  const video = stream.getVideoTracks()[0]
  for (const track of stream.getTracks()) if (track !== video) track.stop()
  if (!video) throw new Error('No camera available')
  if ('contentHint' in video) video.contentHint = target.hint
  const release = streaming().hold(false)
  video.addEventListener('ended', release, { once: true })
  return { video, audio: null, audioNote: false, release }
}

// What a screen sender spends: bits and frames a second, what it keeps when bandwidth is low,
// and how far it scales the picture down (not at all unless said).
export interface SendBudget {
  bitrate: number
  fps: number
  degradation: ShareTarget['degradation']
  scale?: number
}

// Gives a screen sender a budget, and what it keeps when bandwidth is low: the picture's size
// for text and detail, its frame rate for motion. Each step applies separately, so if a browser
// rejects one, the other still applies. Without setParameters, or before negotiation, the sender
// uses defaults.
export async function tuneScreen(sender: RTCRtpSender, target: SendBudget) {
  if (typeof sender.getParameters !== 'function' || typeof sender.setParameters !== 'function')
    return
  const apply = async (edit: (params: RTCRtpSendParameters) => boolean) => {
    try {
      const params = sender.getParameters()
      if (edit(params)) await sender.setParameters(params)
    } catch {
      // Not supported here; the defaults apply.
    }
  }
  await apply(params => {
    const [enc] = params.encodings ?? []
    const scale = target.scale ?? 1
    if (
      !enc ||
      (enc.maxBitrate === target.bitrate &&
        enc.maxFramerate === target.fps &&
        (enc.scaleResolutionDownBy ?? 1) === scale)
    )
      return false
    enc.maxBitrate = target.bitrate
    enc.maxFramerate = target.fps
    if ((enc.scaleResolutionDownBy ?? 1) !== scale) enc.scaleResolutionDownBy = scale
    return true
  })
  await apply(params => {
    const p = params as RTCRtpSendParameters & { degradationPreference?: string }
    if (!p.encodings?.length || p.degradationPreference === target.degradation) return false
    p.degradationPreference = target.degradation
    return true
  })
}
