/* global registerProcessor, AudioWorkletProcessor */
// Plays the sound the desktop app captures for a screen share into the page: chunks of 16-bit
// stereo samples at the context's rate arrive on the port and leave as the node's output. Playing
// starts once a little is buffered, and the buffer is kept short, so the share's sound stays close
// to its picture.

export const FEED = {
  // Frames buffered before playing starts, and the most kept; older frames go first.
  startFrames: 1920,
  maxFrames: 9600,
}

export class Feed {
  constructor() {
    this.left = new Float32Array(FEED.maxFrames)
    this.right = new Float32Array(FEED.maxFrames)
    this.read = 0
    this.size = 0
    this.playing = false
  }

  // Adds interleaved 16-bit little-endian stereo samples.
  push(bytes) {
    const samples = new Int16Array(bytes, 0, Math.floor(bytes.byteLength / 2))
    const frames = Math.floor(samples.length / 2)
    for (let i = 0; i < frames; i++) {
      if (this.size === FEED.maxFrames) {
        this.read = (this.read + 1) % FEED.maxFrames
        this.size--
      }
      const at = (this.read + this.size) % FEED.maxFrames
      this.left[at] = samples[2 * i] / 32768
      this.right[at] = samples[2 * i + 1] / 32768
      this.size++
    }
  }

  // Fills `left` and `right` with the next frames, silence where there are none.
  pull(left, right) {
    if (!this.playing && this.size >= FEED.startFrames) this.playing = true
    for (let i = 0; i < left.length; i++) {
      if (this.playing && this.size > 0) {
        left[i] = this.left[this.read]
        right[i] = this.right[this.read]
        this.read = (this.read + 1) % FEED.maxFrames
        this.size--
      } else {
        left[i] = 0
        right[i] = 0
      }
    }
    if (this.size === 0) this.playing = false
  }
}

if (typeof registerProcessor === 'function') {
  registerProcessor(
    'rchat-pcm-feed',
    class extends AudioWorkletProcessor {
      constructor() {
        super()
        this.feed = new Feed()
        this.done = false
        this.port.onmessage = ({ data }) => {
          if (data === 'stop') this.done = true
          else if (data instanceof ArrayBuffer) this.feed.push(data)
        }
      }

      process(_, outputs) {
        if (this.done) return false
        const [left, right] = outputs[0]
        if (left) this.feed.pull(left, right ?? new Float32Array(left.length))
        return true
      }
    }
  )
}
