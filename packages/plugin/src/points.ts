export type HookKind = 'event' | 'before' | 'after' | 'around' | 'replace' | 'slot' | 'provider'
export interface HookPoint {
  readonly id: string
  readonly kind: HookKind
  readonly lane: 'sync' | 'async'
  readonly permission: string
  readonly description: string
}

export const points: readonly HookPoint[] = Object.freeze([
  {
    id: 'message.incoming@1',
    kind: 'event',
    lane: 'async',
    permission: 'read:messages',
    description: 'observe an incoming message',
  },
  {
    id: 'message.send@1',
    kind: 'before',
    lane: 'async',
    permission: 'act:send',
    description: 'inspect a message before it is sent',
  },
  {
    id: 'action.register@1',
    kind: 'event',
    lane: 'sync',
    permission: 'ui:actions',
    description: 'register an action',
  },
  {
    id: 'ui.slot@1',
    kind: 'slot',
    lane: 'async',
    permission: 'ui:slots',
    description: 'render a supported interface slot',
  },
])

export const pointById = new Map(points.map(point => [point.id, point]))
