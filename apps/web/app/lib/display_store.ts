import { useSyncExternalStore } from 'react'
import { create } from 'zustand'
import {
  DISPLAY_DEFAULT,
  DISPLAY_KEY,
  displaySetting,
  messageLook,
  parseDisplay,
  zoomed,
  type Display,
  type MessageLook,
  type ZoomStep,
} from './display'

interface DisplayState {
  display: Display
  // Read from this device's storage; true once done.
  loaded: boolean
  load: () => void
  change: (patch: Partial<Display>) => void
  zoom: (step: ZoomStep) => void
}

// This device's display record, the same for every account on it.
export const useDisplay = create<DisplayState>((set, get) => {
  const change = (patch: Partial<Display>) => {
    const display = parseDisplay(JSON.stringify({ v: 1, ...get().display, ...patch }))
    displaySetting.write(display)
    set({ display })
  }
  return {
    display: DISPLAY_DEFAULT,
    loaded: false,
    load: () => set({ display: displaySetting.read(), loaded: true }),
    change,
    zoom: step => change({ zoom: zoomed(get().display.zoom, step) }),
  }
})

// Another tab of this browser changed the record.
export const isDisplayKey = (key: string | null) => key === DISPLAY_KEY

const lookKey = () => {
  const { compact, compactAvatars } = useDisplay.getState().display
  return compact ? (compactAvatars ? 2 : 1) : 0
}

// What message rows draw on this device (`messageLook`). Rows only draw once the record is read,
// so a page drawn ahead of time reads the record too.
export function useMessageLook(inThread = false): MessageLook {
  const key = useSyncExternalStore(useDisplay.subscribe, lookKey, lookKey)
  return messageLook({ compact: key > 0, compactAvatars: key === 2 }, inThread)
}
