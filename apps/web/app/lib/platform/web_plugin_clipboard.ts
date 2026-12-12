import { inShell } from './desktop'

const MIB = 1024 * 1024
export const CLIP_TEXT = 16 * MIB
export const CLIP_BYTES = 256 * MIB
export const CLIP_CHUNK = 8 * MIB

export type ClipData =
  | { readonly sensitive: true }
  | {
      readonly sensitive: false
      readonly formats: ReadonlyMap<string, Blob>
      readonly files: readonly File[]
    }

export interface BrowserClipboard {
  focused(): boolean
  read?: (signal: AbortSignal) => Promise<ClipData | null>
  write?: (formats: ReadonlyMap<string, Blob>, signal: AbortSignal) => Promise<boolean>
  pastes?: (files: boolean, deliver: (data: ClipData) => void) => () => void
}

const textTypes = ['text/plain', 'text/html']
const hidden = new Set([
  'org.nspasteboard.concealedtype',
  'org.nspasteboard.transienttype',
  'excludeclipboardcontentfrommonitorprocessing',
  'canincludeinclipboardhistory',
  'x-kde-passwordmanagerhint',
  'extra_is_sensitive',
])
const sensitive = (types: readonly string[]) =>
  types.some(type => hidden.has(type.toLowerCase().replace(/^web /, '')))

export const clipType = (type: string) =>
  type === 'image/png' ||
  textTypes.includes(type) ||
  /^web [a-z0-9.+-]{1,64}\/[a-z0-9.+-]{1,64}$/.test(type)

export function fitsClipboard(formats: ReadonlyMap<string, Blob>) {
  if (formats.size > 64) return false
  let total = 0
  for (const [type, item] of formats) {
    if (!clipType(type) || (textTypes.includes(type) && item.size > CLIP_TEXT)) return false
    total += item.size
    if (total > CLIP_BYTES) return false
  }
  return true
}

// A paste target belongs to a host-drawn plugin surface. There is no document
// listener, access to unrelated input fields, polling or native bridge here.
export function webPluginClipboard(target: HTMLElement): BrowserClipboard | null {
  if (
    inShell() ||
    typeof navigator === 'undefined' ||
    typeof document === 'undefined' ||
    !globalThis.isSecureContext ||
    target.ownerDocument !== document ||
    target === document.body ||
    target === document.documentElement
  )
    return null
  const focused = () =>
    target.isConnected && document.visibilityState === 'visible' && document.hasFocus()
  const service = navigator.clipboard
  const device: BrowserClipboard = {
    focused,
    pastes(files, deliver) {
      const paste = (event: ClipboardEvent) => {
        const data = event.clipboardData
        if (!focused() || !event.isTrusted || event.target !== target || !data) return
        if (sensitive(data.types)) return deliver({ sensitive: true })
        const items = new Map<string, Blob>()
        for (const type of textTypes) {
          if (!data.types.includes(type)) continue
          const text = data.getData(type)
          if (text.length > CLIP_TEXT) return
          items.set(type, new Blob([text], { type }))
        }
        if (!fitsClipboard(items) || (files && data.files.length > 256)) return
        const copied = files ? Array.from(data.files) : []
        if (items.size || copied.length)
          deliver({ sensitive: false, formats: items, files: copied })
      }
      target.addEventListener('paste', paste)
      return () => target.removeEventListener('paste', paste)
    },
  }
  if (typeof service?.read === 'function' || typeof service?.readText === 'function')
    device.read = async signal => {
      if (!focused() || signal.aborted) return null
      const formats = new Map<string, Blob>()
      if (typeof service.read === 'function') {
        const entries = await service.read()
        if (signal.aborted || !focused() || entries.length !== 1) return null
        const [entry] = entries
        if (entry.types.length > 64) return null
        if (sensitive(entry.types)) return { sensitive: true }
        for (const type of entry.types) {
          if (!clipType(type)) continue
          const item = await entry.getType(type)
          if (!focused() || signal.aborted) return null
          formats.set(type, item)
          if (!fitsClipboard(formats)) return null
        }
      } else {
        const text = await service.readText()
        if (!focused() || signal.aborted || text.length > CLIP_TEXT) return null
        formats.set('text/plain', new Blob([text], { type: 'text/plain' }))
      }
      return formats.size && fitsClipboard(formats)
        ? { sensitive: false, formats, files: [] }
        : null
    }
  if (typeof service?.write === 'function' || typeof service?.writeText === 'function')
    device.write = async (formats, signal) => {
      if (!focused() || signal.aborted || !formats.size || !fitsClipboard(formats)) return false
      if (typeof service.write === 'function' && typeof ClipboardItem !== 'undefined') {
        await service.write([new ClipboardItem(Object.fromEntries(formats))])
      } else {
        const plain = formats.get('text/plain')
        if (!plain || formats.size !== 1) return false
        const text = await plain.text()
        if (!focused() || signal.aborted) return false
        await service.writeText(text)
      }
      return true
    }
  return Object.freeze(device)
}
