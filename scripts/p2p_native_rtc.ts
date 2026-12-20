// cargo build -p rchat-p2p-native --example rtc_peer
// bun scripts/p2p_native_rtc.ts [path to rtc_peer]
// No signaling service is needed. The browser and the native example exchange SDP on
// stdio, then a frame, its reverse and an acknowledgement travel over each data channel.
import { spawn } from 'node:child_process'
import { networkInterfaces } from 'node:os'
import { createInterface } from 'node:readline'
import { chromium, firefox, type Page } from 'playwright-core'

const binary = process.argv[2] ?? 'target/debug/examples/rtc_peer'
const address =
  Object.values(networkInterfaces())
    .flat()
    .find(iface => iface?.family === 'IPv4' && !iface.internal)?.address ?? '127.0.0.1'
type TestWindow = Window & { pc: RTCPeerConnection; received: Promise<void> }

async function check(page: Page, label: string, caller: boolean) {
  const proc = spawn(binary, [address, label, caller ? 'offer' : 'answer'], {
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 35_000,
  })
  const exited = new Promise<number | null>((resolve, reject) => {
    proc.on('error', reject)
    proc.on('close', resolve)
  })
  const lines = createInterface({ input: proc.stdout })[Symbol.asyncIterator]()
  const sdp = async (): Promise<string> => {
    const line = await lines.next()
    if (line.done) throw new Error('Native peer stopped before negotiation')
    return JSON.parse(line.value)
  }
  try {
    const offer = caller ? await sdp() : null
    const local = await page.evaluate(
      async ({ offer, label }) => {
        const test = window as unknown as TestWindow
        const pc = (test.pc = new RTCPeerConnection())
        test.received = new Promise((resolve, reject) => {
          const timer = setTimeout(
            () => reject(new Error('No WebRTC reply (' + pc.connectionState + ')')),
            22000
          )
          function listen(channel: RTCDataChannel) {
            if (channel.label !== label || !channel.ordered)
              throw new Error('Unexpected data channel')
            channel.binaryType = 'arraybuffer'
            const start = () => channel.send(Uint8Array.from({ length: 16384 }, (_, i) => i & 255))
            if (channel.readyState === 'open') start()
            else channel.onopen = start
            channel.onmessage = ({ data }) => {
              const bytes = new Uint8Array(data)
              if (bytes.length !== 16384 || bytes.some((v, i) => v !== 255 - (i & 255))) {
                reject(new Error('Native frame mismatch'))
                return
              }
              clearTimeout(timer)
              channel.send(new Uint8Array([7]))
              resolve()
            }
          }
          if (offer) pc.ondatachannel = event => listen(event.channel)
          else listen(pc.createDataChannel(label))
        })
        if (offer) await pc.setRemoteDescription({ type: 'offer', sdp: offer })
        await pc.setLocalDescription(offer ? await pc.createAnswer() : await pc.createOffer())
        if (pc.iceGatheringState !== 'complete') {
          await new Promise<void>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error('ICE gathering timeout')), 6000)
            pc.onicegatheringstatechange = () => {
              if (pc.iceGatheringState === 'complete') {
                clearTimeout(timer)
                resolve()
              }
            }
          })
        }
        return pc.localDescription!.sdp
      },
      { offer, label }
    )
    proc.stdin.end(JSON.stringify(local) + '\n')
    if (!caller) {
      await page.evaluate(
        answer =>
          (window as unknown as TestWindow).pc.setRemoteDescription({
            type: 'answer',
            sdp: answer,
          }),
        await sdp()
      )
    }
    await page.evaluate(() => (window as unknown as TestWindow).received)
    if ((await exited) !== 0) throw new Error('Native peer failed')
    console.log('ok', label, caller ? 'native offered' : 'browser offered')
  } finally {
    if (proc.exitCode === null) proc.kill()
    await page.close()
  }
}

for (const engine of [chromium, firefox]) {
  const browser = await engine.launch({ headless: true })
  try {
    console.log(engine.name())
    for (const caller of [true, false]) {
      for (const label of ['rcp1', 'rcp1b']) await check(await browser.newPage(), label, caller)
    }
  } finally {
    await browser.close()
  }
}
