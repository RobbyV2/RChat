import { digestHex } from '../../sha256'
import { compileRust } from './builder'
import { compareBuild, type BuiltFiles } from './compare'
import { planRustBuild, rustSourceArchive } from './planner'
import { packageWorker, type SourcePluginInput } from './source'
import { verifiedToolchain, type RustToolchain } from './toolchain'
import { rustWorker } from './rust_worker'

type Details = Omit<SourcePluginInput, 'worker'>

// Review first. The unexposed plan captures the exact bytes shown to the user.
// Call build directly from a user gesture so browsers can open the isolated tab.
export async function prepareRustPlugin(
  source: string | Uint8Array,
  toolchain: RustToolchain,
  expectedHash?: string
) {
  if (!verifiedToolchain(toolchain)) throw new Error('Choose a verified Rust toolchain.')
  const archive = typeof source === 'string' ? rustSourceArchive(source, toolchain.id) : source
  const plan = await planRustBuild(archive, toolchain.id, expectedHash)
  return {
    sourceHash: plan.sourceHash,
    files: [...plan.files.keys()],
    crates: plan.commands.map(c => c.crate),
    frozen: plan.commands.some(c => c.generated),
    read(path: string) {
      const bytes = plan.files.get(path)
      if (!bytes) throw new Error('Unknown source file.')
      return (
        new TextDecoder().decode(bytes.subarray(0, 65536)) +
        (bytes.length > 65536 ? '\n… [preview truncated]' : '')
      )
    },
    async build(
      details: Details,
      signal: AbortSignal,
      progress?: (label: string) => void,
      release: BuiltFiles | null = null
    ) {
      const wasm = await compileRust(plan, toolchain, signal, progress)
      signal.throwIfAborted()
      const result = packageWorker(
        { ...details, worker: rustWorker },
        {
          toolchain: toolchain.id,
          pin: toolchain.pin,
          sourceHash: plan.sourceHash,
          wasm,
        }
      )
      const wasmHash = digestHex(wasm)
      const comparison = compareBuild(
        {
          sourceHash: plan.sourceHash,
          toolchain: toolchain.id,
          esbuild: null,
          manifest: digestHex(result.manifest),
          files: { 'worker.js': result.hash, 'plugin.wasm': wasmHash },
        },
        release,
        new Set(toolchain.reproducible ? [toolchain.id] : [])
      )
      return { ...result, wasm, wasmHash, comparison }
    },
  }
}

export type RustProject = Awaited<ReturnType<typeof prepareRustPlugin>>
