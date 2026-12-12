import { Serial } from '../negotiation'
import { time } from '../platform/time'

export type SenderTune = (sender: RTCRtpSender) => Promise<void>
export const SEND_TIMEOUT_MS = 10_000

// The relay owns a separate copy of each capture. Revoking one stops that copy
// immediately, even if an earlier WebRTC operation is still waiting.
export class RelaySender {
  private steps = new Serial()
  private current: { track: MediaStreamTrack | null } | null = null
  private finish: (() => void) | null = null

  constructor(
    readonly sender: RTCRtpSender,
    private failed: () => void
  ) {}

  replace(track: MediaStreamTrack | null, tune?: SenderTune) {
    if (this.current?.track !== track) this.current?.track?.stop()
    const next = { track }
    this.current = next
    return this.steps.run(async () => {
      if (this.current !== next) return
      const apply = async () => {
        await this.sender.replaceTrack(track)
        if (track && this.current === next) await tune?.(this.sender)
      }
      await new Promise<void>((resolve, reject) => {
        const finish = (error?: Error) => {
          if (this.finish !== finish) return
          this.finish = null
          cancel()
          if (error) {
            this.close()
            this.failed()
            reject(error)
          } else resolve()
        }
        this.finish = finish
        // A timeout retires the whole relay. A late replacement must never
        // overwrite a later one on a sender with unknown state.
        const cancel = time().after(SEND_TIMEOUT_MS, () =>
          finish(new Error('Relay sender stalled'))
        )
        void apply().then(
          () => finish(),
          () => finish(this.current === next ? new Error('Relay sender unavailable') : undefined)
        )
      })
    })
  }

  close() {
    this.current?.track?.stop()
    this.current = null
    this.finish?.()
  }
}
