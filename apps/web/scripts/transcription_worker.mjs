// Build the worker and the matching CPU-only ONNX factory as one ES module.
// This keeps WebViews from having to import more scripts from inside a worker.
import { build, write } from 'bun'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, URL } from 'node:url'

const transformers = createRequire(import.meta.url).resolve('@huggingface/transformers')
const ort = createRequire(transformers).resolve('onnxruntime-web/ort-wasm-simd-threaded.wasm')
const bundle = await build({
  entrypoints: [
    fileURLToPath(new URL('../app/lib/transcription/local.worker.ts', import.meta.url)),
  ],
  target: 'browser',
  format: 'esm',
  minify: true,
  plugins: [
    {
      name: 'whisper-cpu',
      setup(build) {
        build.onResolve({ filter: /^@huggingface\/transformers$/ }, () => ({
          path: join(dirname(transformers), 'transformers.web.min.js'),
        }))
        build.onResolve({ filter: /^onnxruntime-web\/webgpu$/ }, () => ({
          path: join(dirname(ort), 'ort.wasm.bundle.min.mjs'),
        }))
      },
    },
  ],
})
if (!bundle.success || bundle.outputs.length !== 1)
  throw new AggregateError(bundle.logs, 'Cannot bundle the local transcription worker')
await write(process.argv[2], bundle.outputs[0])
