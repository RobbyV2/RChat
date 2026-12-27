import { time } from '../../platform/time'
import {
  cacheLibraries,
  verifiedToolchain,
  type RustLibrary,
  type RustToolchain,
} from './toolchain'
import { validSha256 } from '../../sha256'
import type { RustPlan } from './planner'
import { validatePluginWasm } from '../wasm'

// Retain only the last successful job's bounded, locally produced rlibs. Never
// accept an rlib from a source archive, server, or another toolchain.
const cache = new WeakMap<RustToolchain, Map<string, RustLibrary>>()

type Job = { plan: RustPlan; toolchain: RustToolchain; progress?: (label: string) => void }

export function probeRustBuilder(signal: AbortSignal) {
  return openBuilder(signal)
}

export function compileRust(
  plan: RustPlan,
  toolchain: RustToolchain,
  signal: AbortSignal,
  progress?: (label: string) => void
) {
  if (!verifiedToolchain(toolchain)) throw new Error('Choose a verified Rust toolchain.')
  return openBuilder(signal, { plan, toolchain, progress })
}

function openBuilder(signal: AbortSignal): Promise<void>
function openBuilder(signal: AbortSignal, job: Job): Promise<Uint8Array>
function openBuilder(signal: AbortSignal, job?: Job) {
  signal.throwIfAborted()
  if (typeof window === 'undefined' || typeof BroadcastChannel !== 'function')
    throw new Error('An isolated browser tab is required for Rust builds.')
  const token = Array.from(crypto.getRandomValues(new Uint8Array(16)), b =>
    b.toString(16).padStart(2, '0')
  ).join('')
  const channel = new BroadcastChannel('rchat-rust-' + token)
  return new Promise<Uint8Array | void>((resolve, reject) => {
    let ready = false
    let finished = false
    let step = 0
    let cancelTimer: () => void
    const finish = (error?: unknown, wasm?: Uint8Array) => {
      if (finished) return
      finished = true
      cancelTimer?.()
      signal.removeEventListener('abort', abort)
      window.removeEventListener('pagehide', abort)
      if (error || !job) channel.postMessage({ type: 'cancel' })
      channel.close()
      if (error) reject(error)
      else resolve(wasm)
    }
    const abort = () => finish(new Error('Rust build cancelled.'))
    signal.addEventListener('abort', abort, { once: true })
    window.addEventListener('pagehide', abort, { once: true })
    const timeout = (ms: number, message: string) => {
      cancelTimer?.()
      cancelTimer = time().after(ms, () => finish(new Error(message)))
    }
    channel.onmessageerror = () => finish(new Error('The Rust builder could not reply.'))
    channel.onmessage = async ({ data }) => {
      try {
        if (data?.type === 'error') throw new Error(String(data.message).slice(0, 32768))
        if (!job) {
          if (data?.type !== 'ready') throw new Error('Invalid reply from the Rust builder.')
          return finish()
        }
        const { plan, toolchain, progress } = job
        if (data?.type === 'ready' && !ready) {
          ready = true
          progress?.('Loading rustc in the isolated tab…')
          if (finished) return
          timeout(60000, 'The Rust compiler could not start.')
          channel.postMessage({
            type: 'compile',
            ...plan,
            ...toolchain,
            cache: cache.get(toolchain) ?? new Map(),
          })
          return
        }
        if (
          ready &&
          data?.type === 'progress' &&
          data.index === step &&
          step < plan.commands.length
        ) {
          const command = plan.commands[step++]
          timeout(10 * 60 * 1000 + 5000, 'Rust compilation timed out.')
          progress?.(
            (data.cached ? 'Reusing ' : 'Compiling ') +
              command.crate +
              ' (' +
              step +
              '/' +
              plan.commands.length +
              ')'
          )
          return
        }
        if (
          ready &&
          data?.type === 'done' &&
          step === plan.commands.length &&
          data.wasm instanceof Uint8Array &&
          data.wasm.byteLength <= 16 * 1024 * 1024 &&
          Array.isArray(data.cached) &&
          data.cached.length === step - 1
        ) {
          const libs = new Map<string, RustLibrary>()
          let bytes = 0
          for (const [key, body, digest] of data.cached) {
            if (
              !validSha256(key) ||
              !validSha256(digest) ||
              !(body instanceof Blob) ||
              (bytes += body.size) > 96 * 1024 * 1024
            )
              throw new Error('Invalid Rust build cache.')
            libs.set(key, { body, digest })
          }
          await validatePluginWasm(data.wasm)
          if (finished) return
          const stored = await cacheLibraries(toolchain, libs, signal)
          if (finished) return
          cache.set(toolchain, stored)
          return finish(undefined, data.wasm)
        }
        throw new Error('Invalid reply from the Rust builder.')
      } catch (error) {
        finish(error)
      }
    }
    timeout(
      15000,
      'The isolated Rust builder did not open. Allow this site to open a tab and try again.'
    )
    try {
      window.open('/plugin-builder/#' + token, '_blank', 'noopener,noreferrer')
    } catch (error) {
      finish(error)
    }
  })
}
