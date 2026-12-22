import type { FrameOnboarding, Mode, Widget } from './api/gen'
import type { Message } from './types'
export type { FrameOnboarding, Widget, WidgetConfig } from './api/gen'
export type WidgetMode = Mode
export interface WidgetRoomMetadata {
  server: string
  channel_id: number
  kind: 'text' | 'forum' | 'voice'
  sensitive?: boolean
  // For a frame of a published P2P server: the channel's id there. `server` is then the
  // publication's id.
  room_channel?: string | null
}
// What names the frame's channel on this device: its id in a P2P server, else its number.
export const frameChannelKey = (room: Pick<WidgetRoomMetadata, 'channel_id' | 'room_channel'>) =>
  room.room_channel ?? room.channel_id
export interface WidgetRoom extends WidgetRoomMetadata {
  onboarding?: FrameOnboarding | null
  quick_join?: boolean
  name: string
  participate: boolean
  messages: Message[]
  users: string[]
}
export function widgetUrl(origin: string, widget: Pick<Widget, 'id' | 'read_key'>) {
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
