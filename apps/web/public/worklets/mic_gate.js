/* global registerProcessor, AudioWorkletProcessor, sampleRate */
// The gate in front of a microphone in voice activity mode: audio passes while someone speaks
// and is faded out in between. The threshold is either the one the listener set, or follows the
// room: three times the quiet level of the last two seconds. The gate looks a few milliseconds
// ahead, so the start of a word is not cut off, and reports the level it hears.

export const GATE = {
  // RMS bounds of a threshold, and of an automatic one.
  minRms: 0.0003,
  autoMinRms: 0.000003,
  defaultRms: 0.008,
  maxRms: 0.04,
  // How long the level stays under the threshold before the gate closes.
  releaseMs: 180,
  // The quiet level: this share of the loudness of the last `floorSeconds`, raised a little.
  floorShare: 0.1,
  floorBias: 1.5,
  floorSeconds: 2,
  // An automatic gate stays open this long while it learns the room.
  seedSeconds: 0.3,
  lookaheadSeconds: 0.01,
  attackSeconds: 0.005,
  fadeSeconds: 0.02,
  // Levels are reported this often.
  reportSeconds: 0.05,
}

// The RMS threshold of a sensitivity slider at `level` (0 to 100; 50 is the default threshold).
// The lower half moves in equal ratios, the upper half in equal steps.
export const thresholdOf = level => {
  const at = Number.isFinite(level) ? Math.min(100, Math.max(0, level)) : 50
  if (at <= 50) return GATE.minRms * (GATE.defaultRms / GATE.minRms) ** (at / 50)
  return GATE.defaultRms + (GATE.maxRms - GATE.defaultRms) * ((at - 50) / 50)
}

const BINS = 240
// Half-decibel bins from -120 dB up.
const binOf = rms =>
  Math.min(BINS - 1, Math.max(0, Math.floor((20 * Math.log10(Math.max(1e-6, rms)) + 120) * 2)))

// The gate on one stream of mono blocks at `rate` frames a second. `config`: `apply` (off lets
// everything through), `auto`, and `threshold` (RMS) for a manual gate.
export class Gate {
  constructor(rate, config) {
    this.rate = rate
    this.configure(config)
    this.releaseFrames = Math.round((GATE.releaseMs / 1000) * rate)
    this.delay = new Float32Array(Math.max(1, Math.round(GATE.lookaheadSeconds * rate)))
    this.delayAt = 0
    this.recent = new Float64Array(4)
    this.recentAt = 0
    this.recentCount = 0
    this.recentSum = 0
    this.histogram = new Uint16Array(BINS)
    this.window = new Uint8Array(Math.ceil((GATE.floorSeconds * rate) / 128))
    this.windowAt = 0
    this.windowCount = 0
    this.quiet = 0
    this.frame = 0
    this.seedUntil = GATE.seedSeconds * rate
    this.gain = 1
    this.attack = 1 / (GATE.attackSeconds * rate)
    this.fade = Math.exp(-1 / (GATE.fadeSeconds * rate))
    this.speaking = false
    this.level = { rms: 0, threshold: 0, open: true }
  }

  configure({ apply, auto, threshold }) {
    this.apply = apply === true
    this.auto = auto === true
    this.threshold = Number.isFinite(threshold) ? threshold : GATE.defaultRms
  }

  // The quiet level after one more block of loudness `rms`.
  floor(rms) {
    const bin = binOf(rms)
    if (this.windowCount === this.window.length) this.histogram[this.window[this.windowAt]] -= 1
    else this.windowCount += 1
    this.window[this.windowAt] = bin
    this.windowAt = (this.windowAt + 1) % this.window.length
    this.histogram[bin] += 1
    const target = Math.ceil(this.windowCount * GATE.floorShare)
    let seen = 0
    let at = 0
    while (at < BINS - 1) {
      seen += this.histogram[at]
      if (seen >= target) break
      at += 1
    }
    const level = 10 ** ((at / 2 - 120) / 20) * GATE.floorBias
    return Math.min(GATE.maxRms, Math.max(GATE.autoMinRms / 3, level))
  }

  // Passes one block from `input` to `output` (same length), a lookahead later.
  block(input, output) {
    const length = output.length
    let energy = 0
    for (let i = 0; i < length; i++) {
      const sample = input ? input[i] : 0
      if (Number.isFinite(sample)) energy += sample * sample
    }
    energy /= Math.max(1, length)
    this.recentSum += energy - this.recent[this.recentAt]
    this.recent[this.recentAt] = energy
    this.recentAt = (this.recentAt + 1) % this.recent.length
    this.recentCount = Math.min(this.recent.length, this.recentCount + 1)
    const rms = Math.sqrt(Math.max(0, this.recentSum / this.recentCount))
    const floor = this.floor(rms)
    const threshold = this.auto
      ? Math.min(GATE.maxRms, Math.max(GATE.autoMinRms, floor * 3))
      : this.threshold
    const seeding = this.auto && this.frame < this.seedUntil
    if (seeding) {
      this.speaking = false
      this.quiet = 0
    } else if (Math.sqrt(energy) >= threshold) {
      this.speaking = true
      this.quiet = 0
    } else if (rms < threshold * 0.7) {
      this.quiet += length
      if (this.quiet >= this.releaseFrames) this.speaking = false
    } else this.quiet = 0
    const open = !this.apply || this.speaking || seeding
    for (let i = 0; i < length; i++) {
      this.gain = open ? Math.min(1, this.gain + this.attack) : this.gain * this.fade
      const sample = input && Number.isFinite(input[i]) ? input[i] : 0
      output[i] = this.delay[this.delayAt] * this.gain
      this.delay[this.delayAt] = sample
      this.delayAt = (this.delayAt + 1) % this.delay.length
    }
    this.frame += length
    this.level = { rms, threshold, open }
    return this.level
  }
}

if (typeof registerProcessor === 'function') {
  registerProcessor(
    'rchat-mic-gate',
    class extends AudioWorkletProcessor {
      constructor(options) {
        super()
        this.gate = new Gate(sampleRate, options.processorOptions)
        this.open = true
        this.reportAt = 0
        this.done = false
        this.port.onmessage = ({ data }) => {
          if (data.type === 'config') this.gate.configure(data)
          if (data.type === 'stop') this.done = true
        }
      }

      process(inputs, outputs) {
        if (this.done) return false
        const output = outputs[0][0]
        if (!output) return true
        const level = this.gate.block(inputs[0][0], output)
        for (let channel = 1; channel < outputs[0].length; channel++)
          outputs[0][channel].set(output)
        if (level.open !== this.open || this.gate.frame >= this.reportAt) {
          this.open = level.open
          this.reportAt = this.gate.frame + GATE.reportSeconds * sampleRate
          this.port.postMessage({ type: 'level', ...level })
        }
        return true
      }
    }
  )
}
