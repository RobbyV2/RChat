import { FULL, known, netCovers, netHost, reserved, risk } from './perm_text'
import { summary } from './summary'

export type SharedHost = (name: string) => boolean
export interface PermissionLists {
  required: readonly string[]
  optional: readonly string[]
}

export type PermissionIssue =
  | { kind: 'dup' | 'unknown' | 'reserved'; perm: string }
  | { kind: 'full-optional' }
  | { kind: 'needs'; perm: string; needs: string }

const prerequisites = new Map([
  ['read:encrypted', 'read:messages'],
  ['media:effects', 'act:calls'],
  ['clipboard:files', 'clipboard:read'],
  ['clipboard:secrets', 'clipboard:read'],
])

export function covers(grants: readonly string[], permission: string): boolean {
  if (risk(permission) === null) return false
  if (grants.includes(permission)) return true
  if (permission === 'clipboard:read') return grants.includes('clipboard:watch')
  const requested = netHost(permission)
  return (
    requested !== null &&
    grants.some(grant => {
      const host = netHost(grant)
      return host !== null && netCovers(host, requested)
    })
  )
}

export function permissionIssues(
  { required, optional }: PermissionLists,
  shared: SharedHost
): PermissionIssue[] {
  const issues: PermissionIssue[] = []
  const seen = new Set<string>()
  const all = [...required, ...optional]
  for (const perm of all) {
    if (reserved(perm)) issues.push({ kind: 'reserved', perm })
    else if (!known(perm, shared)) issues.push({ kind: 'unknown', perm })
    if (seen.has(perm)) issues.push({ kind: 'dup', perm })
    seen.add(perm)
  }
  if (optional.includes(FULL)) issues.push({ kind: 'full-optional' })
  for (const perm of all) {
    const needs = prerequisites.get(perm)
    if (needs && !covers(required.includes(perm) ? required : all, needs))
      issues.push({ kind: 'needs', perm, needs })
  }
  return issues
}

export const clipboardTrust = (p: string) => p.startsWith('clipboard:') && risk(p) === 'C'

// A narrower required permission can replace a broader grant. Optional permissions never
// grow automatically, even when covered by something that is about to be dropped.
export function updatePermissions(granted: readonly string[], next: PermissionLists) {
  const added = next.required.filter(p => !covers(granted, p) || clipboardTrust(p))
  const retained = new Set(next.required)
  for (const p of next.optional) if (granted.includes(p) && !clipboardTrust(p)) retained.add(p)
  for (const p of retained) {
    const needs = prerequisites.get(p)
    if (needs && !covers([...retained], needs)) retained.delete(p)
  }
  const dropped = granted.filter(p => !retained.has(p))
  return {
    held: granted.includes(FULL) || next.required.includes(FULL) || added.length > 0,
    added,
    dropped,
  }
}

// Even a write-only clipboard plugin needs a device-side capability. Risk
// determines the review UI, independently of who issues the native handle.
export const needsMirror = (perms: readonly string[]) =>
  perms.some(p => p.startsWith('clipboard:') || risk(p) === 'H' || risk(p) === 'C') ||
  summary(perms).passesOn
