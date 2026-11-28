// Server admins as the shared admin rules (`rchat_perms::admins`) read them. On hosted servers an
// admin whose stored mask is 0 holds every permission and ranks as an owner; the viewer is staff
// when a site admin, an owner when they hold every permission.

import { mayAdmin, type Actor, type Rank } from './perms'
import { ALL_PERMS } from './types'

// Every permission an admin mask carries (stored 0 means all).
export const adminMaskOf = (stored: bigint) => (stored === 0n ? ALL_PERMS : stored & ALL_PERMS)

export const hostedAdminRank = (stored: bigint): Rank =>
  stored === 0n ? { tier: 'owner' } : { tier: 'admin', adminMask: adminMaskOf(stored) }

export const hostedViewer = (perms: bigint, siteAdmin: boolean): Actor => ({
  rank: { tier: siteAdmin ? 'staff' : perms === ALL_PERMS ? 'owner' : 'role', pos: 0 },
  bits: perms,
})

// Whether the viewer may take admin from someone whose stored mask is `stored`.
export const mayRevokeHosted = (perms: bigint, siteAdmin: boolean, stored: bigint) =>
  mayAdmin('revoke', hostedViewer(perms, siteAdmin), hostedAdminRank(stored), adminMaskOf(stored))

// Whether the viewer may change an admin's stored mask from `stored` to `next`.
export const maySetHosted = (perms: bigint, siteAdmin: boolean, stored: bigint, next: bigint) =>
  mayAdmin(
    'set',
    hostedViewer(perms, siteAdmin),
    hostedAdminRank(stored),
    adminMaskOf(next),
    adminMaskOf(stored)
  )
