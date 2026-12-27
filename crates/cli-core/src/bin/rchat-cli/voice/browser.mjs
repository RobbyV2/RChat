// Local browser peer for media.rs's opt-in integration test. The only
// audio source is Web Audio's oscillator. No page visit, mic or speakers.
import { chromium } from 'playwright-core'
import { createInterface } from 'node:readline'
import process from 'node:process'
import { clearTimeout, setTimeout } from 'node:timers'

const input = createInterface({ input: process.stdin })[Symbol.asyncIterator]()
const browser = await chromium.launch({
  executablePath: process.env.RCHAT_VOICE_CHROMIUM,
  args: [
    '--autoplay-policy=no-user-gesture-required',
    '--disable-audio-output',
    '--allow-loopback-in-peer-connection',
  ],
})
const timer = setTimeout(() => void browser.close(), 15000)
try {
  const page = await browser.newPage()
  const nativeOffers = process.argv[2] === 'native'
  const offer = nativeOffers ? JSON.parse((await input.next()).value) : null
  const description = await page.evaluate(async offer => {
    const peer = (globalThis.peer = new globalThis.RTCPeerConnection({ iceServers: [] }))
    const audio = (globalThis.audio = new globalThis.AudioContext({
      sampleRate: 48000,
      sinkId: { type: 'none' },
    }))
    const oscillator = audio.createOscillator()
    oscillator.frequency.value = 1000
    const destination = audio.createMediaStreamDestination()
    oscillator.connect(destination)
    oscillator.start()
    await audio.resume()
    if (offer) await peer.setRemoteDescription(offer)
    peer.addTrack(destination.stream.getAudioTracks()[0], destination.stream)
    if (!offer) {
      // A browser reserves the other media slots even on an audio call.
      for (const slot of ['video', 'video', 'audio']) peer.addTransceiver(slot)
    }
    await peer.setLocalDescription()
    if (peer.iceGatheringState !== 'complete') {
      await new Promise(resolve => {
        peer.onicegatheringstatechange = () => {
          if (peer.iceGatheringState === 'complete') resolve()
        }
      })
    }
    return peer.localDescription.toJSON()
  }, offer)
  process.stdout.write(JSON.stringify(description) + '\n')
  if (!nativeOffers) {
    const answer = JSON.parse((await input.next()).value)
    await page.evaluate(answer => globalThis.peer.setRemoteDescription(answer), answer)
  }
  await input.next()
} finally {
  clearTimeout(timer)
  await browser.close()
  process.stdin.destroy()
}
