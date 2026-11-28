import type { Mode, Widget } from './api/gen'
import type { Message } from './types'
export type { Widget, WidgetConfig } from './api/gen'
export type WidgetMode = Mode
export interface WidgetRoomMetadata {
  server: string
  channel_id: number
  kind: 'text' | 'voice'
  sensitive?: boolean
}
export interface WidgetRoom extends WidgetRoomMetadata {
  name: string
  participate: boolean
  messages: Message[]
  users: string[]
}
export function widgetUrl(origin: string, widget: Widget) {
  const url = new URL('/widget/', origin)
  url.searchParams.set('id', widget.id)
  if (widget.read_key) url.hash = new URLSearchParams({ key: widget.read_key }).toString()
  return url.toString()
}
export function embedCode(url: string, voice: boolean) {
  return `<iframe src="${url}" title="${voice ? 'Voice room' : 'Channel chat'}" width="400" height="480" style="max-width:100%;border:0"${voice ? ' allow="microphone"' : ''}></iframe>`
}
export function parentOrigin() {
  if (window.parent === window) return location.origin
  const parent = location.ancestorOrigins?.[0] || document.referrer
  return parent ? new URL(parent).origin : null
}
