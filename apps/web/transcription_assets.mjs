// Ship the standalone browser build and its CPU-only ONNX runtime. The transcription
// worker imports them on demand. Neither model weights nor native Node bindings ship.
import { copyFileSync, mkdirSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { URL } from 'node:url'

export function copyTranscriptionAssets(to) {
  const entry = createRequire(import.meta.url).resolve('@huggingface/transformers')
  const resolve = createRequire(entry).resolve
  mkdirSync(to, { recursive: true })
  copyFileSync(join(dirname(entry), 'transformers.min.js'), join(to, 'transformers.js'))
  copyFileSync(join(dirname(entry), '..', 'LICENSE'), join(to, 'transformers-license.txt'))
  // The npm distribution of onnxruntime-web omits its MIT license file.
  copyFileSync(
    new URL('./transcription_onnx_license.txt', import.meta.url),
    join(to, 'ort-license.txt')
  )
  // Use .js for hosts that serve .mjs with the wrong MIME type.
  for (const [source, name] of [
    ['ort-wasm-simd-threaded.mjs', 'ort.js'],
    ['ort-wasm-simd-threaded.wasm', 'ort.wasm'],
  ]) {
    copyFileSync(resolve('onnxruntime-web/' + source), join(to, name))
  }
}
