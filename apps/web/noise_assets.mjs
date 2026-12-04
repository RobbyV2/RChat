// The noise suppression models the app can run on a microphone: an audio worklet and a
// WebAssembly module each, taken from the installed package and copied into the app's public
// files, so the instance serves them itself. Without the package nothing is copied, and the
// app shows the models as not available.
import { cpSync, mkdirSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'

// Each file of the package's build, and the name it is served under.
export const NOISE_FILES = [
  ['rnnoise/workletProcessor.js', 'rnnoise.js'],
  ['rnnoise.wasm', 'rnnoise.wasm'],
  ['rnnoise_simd.wasm', 'rnnoise_simd.wasm'],
  ['speex/workletProcessor.js', 'speex.js'],
  ['speex.wasm', 'speex.wasm'],
  ['gtcrn/workletProcessor.js', 'gtcrn.js'],
  ['gtcrn.wasm', 'gtcrn.wasm'],
]

// The build folder of the installed package, or null without it.
export const noisePackage = () => {
  try {
    const entry = createRequire(import.meta.url).resolve('@sapphi-red/web-noise-suppressor')
    return dirname(entry)
  } catch {
    return null
  }
}

// Copies the models from `from` into the folder `to`: true when they are there afterwards.
export function copyNoiseAssets(to, from = noisePackage()) {
  if (from === null) return false
  mkdirSync(to, { recursive: true })
  for (const [source, name] of NOISE_FILES) cpSync(join(from, source), join(to, name))
  return true
}
