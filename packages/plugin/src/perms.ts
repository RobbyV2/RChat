export type PermissionRisk = 'L' | 'M' | 'H' | 'C'
export interface Permission {
  readonly id: string
  readonly risk: PermissionRisk
  readonly reads: boolean
  readonly egress: boolean
  readonly text: string
}

export const permissions: readonly Permission[] = Object.freeze([
  {
    id: 'ui:actions',
    risk: 'L',
    reads: false,
    egress: false,
    text: 'add actions to menus and the command palette',
  },
  {
    id: 'ui:slots',
    risk: 'L',
    reads: false,
    egress: false,
    text: 'show content in supported interface areas',
  },
  { id: 'ui:settings', risk: 'L', reads: false, egress: false, text: 'add a settings page' },
  { id: 'read:messages', risk: 'M', reads: true, egress: false, text: 'read messages you can see' },
  { id: 'act:send', risk: 'H', reads: false, egress: true, text: 'send messages as you' },
  {
    id: 'clipboard:read',
    risk: 'H',
    reads: true,
    egress: false,
    text: 'read your clipboard after you allow it',
  },
  {
    id: 'clipboard:write',
    risk: 'M',
    reads: false,
    egress: false,
    text: 'write to your clipboard',
  },
  {
    id: 'storage:local',
    risk: 'L',
    reads: false,
    egress: false,
    text: 'store data on this device',
  },
])

export const permissionById = new Map(permissions.map(permission => [permission.id, permission]))
export const knownPermission = (id: string) => permissionById.has(id)
