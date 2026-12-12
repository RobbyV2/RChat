import type { Time } from '../clock'
import { askHost, type HostChoice } from '../packages/decision'
import {
  CLIP_BYTES,
  CLIP_CHUNK,
  CLIP_TEXT,
  clipType,
  fitsClipboard,
  type BrowserClipboard,
  type ClipData,
} from '../platform/web_plugin_clipboard'
import { granted, type PluginGrants, type ServiceScope } from './grants'
import type { ServicePackage } from './package'
import { egress } from './perm_text'

type FirstUse = 'read' | 'watch' | 'files'
export interface ClipboardQuestion extends HostChoice {
  readonly plugin: ServicePackage
  readonly access: FirstUse
  readonly egress: boolean
}

interface ClipboardHost {
  readonly clock: Time
  present(q: ClipboardQuestion): void
}

interface PasteFile {
  readonly name: string
  readonly type: string
  readonly size: number
  read(offset?: number, length?: number): Promise<Uint8Array | null>
}

type Content = {
  readonly sensitive: false
  readonly formats: readonly string[]
  readonly text?: string
  readonly html?: string
  readonly files?: readonly PasteFile[]
}
export type ClipboardEntry = { readonly seq: number; readonly at: number } & (
  { readonly sensitive: true } | Content
)

type Delivery = (entry: ClipboardEntry, missed: number) => Promise<void>
type Support = true | { readonly reason: string }
type Part =
  | 'read'
  | 'watch'
  | 'files'
  | 'paths'
  | 'secrets'
  | 'history'
  | 'selection'
  | 'find'
  | 'source'
  | 'background'
  | 'write'
  | 'peek'

interface ClipboardApi {
  available(): Readonly<Record<Part, Support>>
  read?(
    handler: string,
    token: string,
    source?: 'clipboard' | 'paste'
  ): Promise<ClipboardEntry | null>
  format?(seq: number, type: string): Promise<Uint8Array | null>
  watch?(deliver: Delivery): Promise<(() => void) | null>
  write?(items: Readonly<Record<string, Uint8Array>>): Promise<boolean>
  clear?(): Promise<boolean>
}

function availability(device: BrowserClipboard): Readonly<Record<Part, Support>> {
  const browser = Object.freeze({ reason: "Your browser doesn't provide this clipboard feature." })
  return Object.freeze({
    read: device.read || device.pastes ? true : browser,
    write: device.write ? true : browser,
    files: device.pastes ? true : browser,
    watch: device.pastes ? true : browser,
    paths: browser,
    selection: browser,
    find: browser,
    source: browser,
    peek: browser,
    history: browser,
    secrets: browser,
    background: Object.freeze({
      reason: 'Your browser only lets the app read the clipboard while you use it.',
    }),
  })
}

// Return a read capability for one pasted file. The browser's File object
// stays private, as do paths and any metadata the member did not grant.
function pasteFile(file: File, current: () => boolean): PasteFile {
  return Object.freeze({
    name: file.name,
    size: file.size,
    type: file.type,
    async read(offset = 0, length = CLIP_CHUNK) {
      if (
        !current() ||
        !Number.isSafeInteger(offset) ||
        offset < 0 ||
        offset > file.size ||
        !Number.isSafeInteger(length) ||
        length < 1 ||
        length > CLIP_CHUNK
      )
        return null
      try {
        const bytes = await file.slice(offset, offset + length).arrayBuffer()
        return current() ? new Uint8Array(bytes) : null
      } catch {
        return null
      }
    },
  })
}

function toBlobs(items: Readonly<Record<string, Uint8Array>>) {
  if (!items || typeof items !== 'object' || Array.isArray(items)) return null
  const types = Object.keys(items)
  if (!types.length || types.length > 64) return null
  let bytes = 0
  const formats = new Map<string, Blob>()
  for (const type of types) {
    const value = items[type]
    if (
      !clipType(type) ||
      !(value instanceof Uint8Array) ||
      (type.startsWith('text/') && value.byteLength > CLIP_TEXT)
    )
      return null
    bytes += value.byteLength
    if (bytes > CLIP_BYTES) return null
    formats.set(type, new Blob([new Uint8Array(value)], { type: type.replace(/^web /, '') }))
  }
  return formats
}

interface Binding {
  plugin: ServicePackage
  revision: AbortSignal
  close(): void
}

export interface ClipboardStatus {
  readonly paused: boolean
  readonly watching: readonly ServicePackage[]
  readonly pausedPlugins: readonly string[]
}

// One controller for the device. A pause invalidates the actual functions
// and removes the listener. Resuming cannot revive a saved function or file.
export function clipboardDesk(host: ClipboardHost) {
  const bindings = new Set<Binding>()
  const paused = new Set<string>()
  const watching = new Set<Binding>()
  const listeners = new Set<() => void>()
  const confirmed = new WeakMap<AbortSignal, Set<string>>()
  let globalPause = false
  const snapshot = (): ClipboardStatus =>
    Object.freeze({
      paused: globalPause,
      watching: Object.freeze([...watching].map(b => b.plugin)),
      pausedPlugins: Object.freeze([...paused]),
    })
  let state = snapshot()
  const publish = () => {
    state = snapshot()
    for (const listener of listeners) listener()
  }
  const enabled = (plugin: ServicePackage) => !globalPause && !paused.has(plugin.id)
  const pause = (on: boolean, plugin?: ServicePackage) => {
    if (!plugin) globalPause = on
    else if (on) paused.add(plugin.id)
    else paused.delete(plugin.id)
    for (const binding of bindings) if (!enabled(binding.plugin)) binding.close()
    publish()
  }

  function connect(
    scope: ServiceScope,
    grants: PluginGrants,
    plugin: ServicePackage,
    device: BrowserClipboard
  ): { api: Readonly<ClipboardApi>; close(): void } | null {
    if (
      !granted(grants) ||
      grants.platform !== 'web' ||
      grants.scope !== scope ||
      !grants.plugins.includes(plugin) ||
      !enabled(plugin) ||
      grants.revision.aborted
    )
      return null
    const held = (permission: string) => grants.has(plugin, 'clipboard:' + permission)
    if (!held('read') && !held('write')) return null
    const revision = grants.revision
    for (const item of bindings)
      if (item.plugin === plugin && item.revision === revision) return null
    const lifetime = new AbortController()
    const signal = lifetime.signal
    const current = () =>
      !signal.aborted &&
      !revision.aborted &&
      !scope.ended.aborted &&
      enabled(plugin) &&
      device.focused()
    let sequence = 0
    let latest: ReadonlyMap<string, Blob> | undefined
    let stopWatch: (() => void) | undefined
    let pending = false
    let writing = false
    const binding: Binding = {
      plugin,
      revision,
      close() {
        if (signal.aborted) return
        bindings.delete(binding)
        revision.removeEventListener('abort', binding.close)
        lifetime.abort()
        latest = undefined
        stopWatch?.()
      },
    }
    bindings.add(binding)
    revision.addEventListener('abort', binding.close, { once: true })
    const allowed = confirmed.get(revision) ?? new Set<string>()
    confirmed.set(revision, allowed)
    const approve = async (access: FirstUse) => {
      const key = plugin.hash + '/' + access
      if (!current()) return false
      if (allowed.has(key)) return true
      const passes = grants.plugins.some(p =>
        [...p.required, ...p.optional].some(name => egress(name) && grants.has(p, name))
      )
      const ok = await askHost(q => host.present(q), { access, plugin, egress: passes }, signal)
      if (!ok || !current()) return false
      allowed.add(key)
      return true
    }

    const expose = async (data: ClipData, files: boolean): Promise<ClipboardEntry | null> => {
      if (!current()) return null
      const seq = ++sequence
      const at = host.clock.now()
      const fresh = () => current() && seq === sequence
      latest = undefined
      if (data.sensitive) return Object.freeze({ seq, at, sensitive: true })
      if (!fitsClipboard(data.formats) || data.files.length > 256) return null
      const formats = new Map(data.formats)
      const text = await formats.get('text/plain')?.text()
      if (!fresh()) return null
      const html = await formats.get('text/html')?.text()
      if (!fresh()) return null
      latest = formats
      return Object.freeze({
        sensitive: false as const,
        seq,
        at,
        formats: Object.freeze([...formats.keys()]),
        ...(text === undefined ? {} : { text }),
        ...(html === undefined ? {} : { html }),
        ...(files && data.files.length
          ? { files: Object.freeze(data.files.map(file => pasteFile(file, fresh))) }
          : {}),
      })
    }

    const support = availability(device)
    const api: ClipboardApi = { available: () => support }
    const read = device.read
    const write = device.write
    const pastes = device.pastes
    const mayWatch = held('watch')
    // A browser with no Async Clipboard can still deliver one deliberate
    // paste. It expires like a gesture and never leaves a hidden watch.
    const nextPaste = (files: boolean) =>
      new Promise<ClipData | null>(resolve => {
        if (!pastes || !current() || stopWatch) return resolve(null)
        const finish = (data: ClipData | null) => {
          remove()
          cancel()
          signal.removeEventListener('abort', abort)
          resolve(current() ? data : null)
        }
        const abort = () => finish(null)
        const remove = pastes(files, finish)
        const cancel = host.clock.after(5000, abort)
        signal.addEventListener('abort', abort, { once: true })
      })
    if (held('read')) {
      if (read || pastes)
        api.read = async (handler, token, source) => {
          if (!current() || pending || !grants.consume(plugin, handler, token)) return null
          pending = true
          try {
            if (!(await approve(mayWatch ? 'watch' : 'read')) || !current()) return null
            const paste = source === 'paste' || !read
            const files = paste && held('files') && (await approve('files'))
            if (!current()) return null
            const seq = sequence
            const entry = paste ? await nextPaste(files) : await read!(signal)
            return entry && sequence === seq && current() ? await expose(entry, files) : null
          } catch {
            return null
          } finally {
            pending = false
          }
        }
      api.format = async (seq, type) => {
        if (!current() || seq !== sequence) return null
        const blob = latest?.get(type)
        if (!blob) return null
        try {
          const bytes = await blob.arrayBuffer()
          return current() && seq === sequence ? new Uint8Array(bytes) : null
        } catch {
          return null
        }
      }
    }
    if (write && held('write')) {
      api.write = async items => {
        if (!current() || writing) return false
        writing = true
        try {
          const formats = toBlobs(items)
          if (!formats || !current()) return false
          const ok = await write(formats, signal)
          if (ok) {
            latest = undefined
            sequence++
          }
          return ok && current()
        } catch {
          return false
        } finally {
          writing = false
        }
      }
      const send = api.write
      api.clear = () => send({ 'text/plain': new Uint8Array() })
    }
    if (pastes && mayWatch)
      api.watch = async deliver => {
        if (!current() || stopWatch || pending) return null
        pending = true
        try {
          if (!(await approve('watch')) || !current()) return null
          const files = held('files') && (await approve('files'))
          if (!current()) return null
          let active = true
          let delivering = false
          let queued: ClipData | undefined
          let missed = 0
          const drain = async (data: ClipData) => {
            delivering = true
            try {
              while (active && current()) {
                const count = missed
                missed = 0
                const entry = await expose(data, files)
                if (active && entry && current()) await deliver(entry, count)
                if (!queued) break
                data = queued
                queued = undefined
              }
            } catch {
              if (active) stopWatch?.()
            } finally {
              delivering = false
              queued = undefined
            }
          }
          const remove = pastes(files, data => {
            if (!active || !current()) return
            if (!delivering) void drain(data)
            else {
              if (queued) missed++
              queued = data
            }
          })
          const stop = () => {
            if (!active) return
            active = false
            queued = undefined
            latest = undefined
            sequence++
            stopWatch = undefined
            watching.delete(binding)
            remove()
            publish()
          }
          stopWatch = stop
          watching.add(binding)
          publish()
          return active ? stop : null
        } finally {
          pending = false
        }
      }
    return Object.freeze({ api: Object.freeze(api), close: binding.close })
  }

  return {
    connect,
    pause,
    snapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}

export type ClipboardDesk = ReturnType<typeof clipboardDesk>
