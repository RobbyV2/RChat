// Ship the standalone browser build and its CPU-only ONNX runtime. The transcription
// worker imports them on demand. Neither model weights nor native Node bindings ship.
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { fileURLToPath, URL } from 'node:url'

export function copyTranscriptionAssets(to) {
  const entry = createRequire(import.meta.url).resolve('@huggingface/transformers')
  const resolve = createRequire(entry).resolve
  mkdirSync(to, { recursive: true })
  // The native shell has its own URL scheme. Avoid a Next worker bootstrap which
  // resolves chunks against location.origin (which may be "null" in a WebView).
  execFileSync(
    'bun',
    [
      fileURLToPath(new URL('./scripts/transcription_worker.mjs', import.meta.url)),
      join(to, 'worker.js'),
    ],
    { stdio: 'inherit' }
  )
  copyFileSync(join(dirname(entry), '..', 'LICENSE'), join(to, 'transformers-license.txt'))
  // The npm distribution of onnxruntime-web omits its MIT license file.
  copyFileSync(
    new URL('./transcription_onnx_license.txt', import.meta.url),
    join(to, 'ort-license.txt')
  )
  copyFileSync(resolve('onnxruntime-web/ort-wasm-simd-threaded.wasm'), join(to, 'ort.wasm'))
}
