import type { Cancel, Time } from '../clock'
import type { DeviceStore } from '../platform/device_store'
import { jsonObject, jsonOr } from '../schema'

export const STYLE_KEY = 'rchat_style'
export const STYLE_OPTIONS_KEY = 'rchat_style_opts'
export const STYLE_INSTANCE_KEY = 'rchat_fx_instance'
export type Style = 'standard' | 'vintage'
interface Options {
  v: 1
  aprilFools: boolean
  dither: boolean
  cursors: boolean
  pixelEverywhere: boolean
}

export function styleOptions(value: unknown): Options {
  const raw =
    value && typeof value === 'object' && 'v' in value && value.v === 1
      ? (value as Record<string, unknown>)
      : {}
  return {
    v: 1,
    aprilFools: raw.aprilFools !== false,
    dither: raw.dither !== false,
    cursors: raw.cursors !== false,
    pixelEverywhere: raw.pixelEverywhere === true,
  }
}

const readStyle = (store: DeviceStore): Style =>
  store.read(STYLE_KEY) === 'vintage' ? 'vintage' : 'standard'

function readOptions(store: DeviceStore) {
  const raw = store.read(STYLE_OPTIONS_KEY)
  return styleOptions(raw && raw.length < 1024 ? jsonOr(raw, jsonObject, null) : null)
}

function april(now: Date, allowed: boolean, style: Style, options: Options) {
  return (
    allowed &&
    style === 'standard' &&
    options.aprilFools &&
    now.getMonth() === 3 &&
    now.getDate() === 1
  )
}

function paint(root: DOMStringMap, value: Style, options: Options) {
  root.style = value
  root.vtDither = options.dither ? 'on' : 'off'
  root.vtCursors = options.cursors ? 'on' : 'off'
  root.vtPixel = options.pixelEverywhere ? 'on' : 'off'
}

// The cached switch can authorize the April style only until the live owner takes over.
export function initialStyle(root: DOMStringMap, store: DeviceStore, now: Date) {
  const style = readStyle(store)
  const options = readOptions(store)
  const festive = april(now, store.read(STYLE_INSTANCE_KEY) === 'on', style, options)
  paint(root, festive ? 'vintage' : style, options)
}

// The same decision before the first paint, as the page's inline script: it has no modules.
export const EARLY_STYLE = `try{var e=document.documentElement.dataset,o={};try{var r=localStorage.getItem('${STYLE_OPTIONS_KEY}');o=r&&r.length<1024?JSON.parse(r):{};if(!o||typeof o!=='object'||o.v!==1)o={}}catch(x){o={}}var s=localStorage.getItem('${STYLE_KEY}')==='vintage',n=new Date(),a=!s&&o.aprilFools!==false&&n.getMonth()===3&&n.getDate()===1&&localStorage.getItem('${STYLE_INSTANCE_KEY}')==='on';e.style=s||a?'vintage':'standard';e.vtDither=o.dither===false?'off':'on';e.vtCursors=o.cursors===false?'off':'on';e.vtPixel=o.pixelEverywhere===true?'on':'off'}catch(x){}`

// Only preferences cross tabs. A temporary override is owned by this tab alone, never
// written to storage, never exported and never restored over another tab's choice.
export function createStyle(
  root: DOMStringMap,
  store: DeviceStore,
  clock: Time,
  changed: () => void
) {
  let style = readStyle(store)
  let options = readOptions(store)
  let permitted = false
  let timeout: Cancel | null = null
  let closed = false
  let savedStyle = true
  let savedOptions = true
  const occasion = () =>
    timeout ? 'minute' : april(new Date(clock.now()), permitted, style, options) ? 'today' : null
  const draw = () => paint(root, occasion() ? 'vintage' : style, options)
  const update = () => {
    draw()
    changed()
  }
  const cancel = () => {
    timeout?.()
    timeout = null
  }
  const stop = () => {
    if (!timeout) return
    cancel()
    update()
  }
  const offStyle = store.watch?.(STYLE_KEY, () => {
    cancel()
    style = readStyle(store)
    savedStyle = true
    update()
  })
  const offOptions = store.watch?.(STYLE_OPTIONS_KEY, () => {
    options = readOptions(store)
    savedOptions = true
    update()
  })

  function saveOptions(next: Options) {
    options = next
    savedOptions = store.write(STYLE_OPTIONS_KEY, JSON.stringify(next))
  }
  function choose(next: Style) {
    if (closed) return
    cancel()
    if (next === 'standard' && occasion() === 'today')
      saveOptions({ ...options, aprilFools: false })
    style = next
    savedStyle = store.write(STYLE_KEY, next)
    update()
  }

  draw()
  return {
    read: () => ({ style, options, occasion: occasion(), saved: savedOptions && savedStyle }),
    shared: () => ({ style, options: { ...options } }),
    importShared(value: unknown) {
      if (closed || !value || typeof value !== 'object') return
      if (
        'options' in value &&
        value.options &&
        typeof value.options === 'object' &&
        'v' in value.options &&
        value.options.v === 1
      )
        saveOptions(styleOptions(value.options))
      if ('style' in value && (value.style === 'standard' || value.style === 'vintage')) {
        cancel()
        style = value.style
        savedStyle = store.write(STYLE_KEY, style)
      }
      update()
    },
    choose,
    change(key: Exclude<keyof Options, 'v'>, on: boolean) {
      if (closed) return
      saveOptions({ ...options, [key]: on })
      update()
    },
    // null means there is no shown owner. A detached tab may not overwrite the
    // cached policy of an account being opened in another window.
    sync(allowed: boolean | null) {
      if (closed) return
      if (allowed !== null) {
        const value = allowed ? 'on' : 'off'
        if (store.read(STYLE_INSTANCE_KEY) !== value) store.write(STYLE_INSTANCE_KEY, value)
      }
      permitted = allowed === true
      draw()
    },
    minute() {
      if (closed || style === 'vintage' || occasion()) return false
      timeout = clock.after(60_000, stop)
      update()
      return true
    },
    stop,
    dispose() {
      if (closed) return
      closed = true
      offStyle?.()
      offOptions?.()
      cancel()
      paint(root, style, options)
    },
  }
}
