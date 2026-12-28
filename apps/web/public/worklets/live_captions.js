/* global registerProcessor, AudioWorkletProcessor */
// The context resamples to 16 kHz and the node mixes down to mono. Cut on
// pauses, keeping a little lead-in for quiet consonants. Never send silence
// on its own, or let a continuous speaker build an unbounded recording.
const RATE = 16000
const LEAD = RATE * 0.16
const PAUSE = RATE * 0.48
const SPEECH = RATE * 0.1
const LIMIT = RATE * 4

export class CaptionPhrases {
  samples = new Float32Array(LIMIT)
  length = 0
  voiced = 0
  quiet = 0

  block(input) {
    let energy = 0
    for (const sample of input) energy += sample * sample
    const speech = energy > input.length * 0.002 ** 2
    if (speech) {
      this.voiced += input.length
      this.quiet = 0
    } else this.quiet += input.length

    const count = Math.min(input.length, LIMIT - this.length)
    this.samples.set(input.subarray(0, count), this.length)
    this.length += count
    if (!this.voiced && this.length >= LEAD * 2) {
      this.samples.copyWithin(0, this.length - LEAD, this.length)
      this.length = LEAD
    }
    if (this.length < LIMIT && (!this.voiced || this.quiet < PAUSE)) return null
    const phrase = this.voiced >= SPEECH ? this.samples.slice(0, this.length) : null
    this.samples.set(input.subarray(count))
    this.length = input.length - count
    this.voiced = speech ? this.length : 0
    this.quiet = 0
    return phrase
  }
}

if (typeof registerProcessor === 'function') {
  registerProcessor(
    'rchat-live-captions',
    class extends AudioWorkletProcessor {
      constructor() {
        super()
        this.phrases = new CaptionPhrases()
        this.waiting = false
        this.done = false
        this.port.onmessage = ({ data }) => {
          if (data === 'stop') this.done = true
          else this.waiting = false
        }
      }

      process(inputs) {
        if (this.done) return false
        const input = inputs[0][0]
        if (!input) return true
        const phrase = this.phrases.block(input)
        // At most one posted phrase if the main thread stalls.
        if (phrase && !this.waiting) {
          this.waiting = true
          this.port.postMessage(phrase, [phrase.buffer])
        }
        return true
      }
    }
  )
}
