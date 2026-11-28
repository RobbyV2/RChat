import { describe, expect, test } from 'bun:test'
import {
  CARD_GAP,
  CARD_MARGIN,
  HIDDEN_PROFILE,
  bannerColor,
  canEditRoles,
  defaultBanner,
  freeRoles,
  heldRoles,
  hslHex,
  identiconHue,
  joinedServer,
  placeCard,
  profileActions,
  roleEditable,
  serverJoinLine,
  validColor,
  type ActionInput,
} from '../profile'
import { ALL_PERMS, Perm, type Profile } from '../types'
import { role, user } from './fixtures'

describe('banner colors', () => {
  test('validColor accepts only #rrggbb', () => {
    expect(validColor('#a1B2c3')).toBe(true)
    for (const bad of ['', '#abc', 'a1b2c3', '#a1b2c', '#a1b2c3d', '#ggggggg', null, undefined])
      expect(validColor(bad)).toBe(false)
  })

  test('hslHex converts known colors', () => {
    expect(hslHex(0, 1, 0.5)).toBe('#ff0000')
    expect(hslHex(120, 1, 0.5)).toBe('#00ff00')
    expect(hslHex(240, 1, 0.25)).toBe('#000080')
    expect(hslHex(0, 0, 1)).toBe('#ffffff')
  })

  test('identicon hue matches minidenticons palette', () => {
    expect(identiconHue('alice')).toBe(280)
    expect(identiconHue('bob')).toBe(0)
    expect(identiconHue('carol')).toBe(40)
    expect(identiconHue('admin')).toBe(200)
    for (const name of ['x', 'Ünïcode😀', 'a'.repeat(200)]) {
      const hue = identiconHue(name)
      expect(hue % 40).toBe(0)
      expect(hue >= 0 && hue < 360).toBe(true)
    }
  })

  test('default banner follows the avatar', () => {
    expect(defaultBanner(user('alice', { avatar_kind: 'color', avatar_color: '#ABCDEF' }))).toBe(
      '#abcdef'
    )
    const identicon = defaultBanner(user('alice'))
    expect(identicon).toBe(hslHex(280, 0.6, 0.42))
    expect(defaultBanner(user('alice'))).toBe(identicon)
    expect(defaultBanner(user('bob'))).toBe(hslHex(0, 0.6, 0.42))
    expect(defaultBanner(user('alice', { avatar_kind: 'color', avatar_color: null }))).toBe(
      identicon
    )
    expect(
      defaultBanner(user('alice', { avatar_kind: 'identicon', avatar_color: '#ABC123' }))
    ).toBe('#abc123')
    expect(defaultBanner(user('alice', { avatar_kind: 'identicon', avatar_color: 'red' }))).toBe(
      identicon
    )
  })

  test('custom banner wins when valid', () => {
    const u = user('alice', { avatar_kind: 'color', avatar_color: '#111111' })
    expect(bannerColor(u, '#FF00AA')).toBe('#ff00aa')
    expect(bannerColor(u, null)).toBe('#111111')
    expect(bannerColor(u, 'red')).toBe('#111111')
    expect(bannerColor(u, undefined)).toBe('#111111')
  })
})

describe('placeCard', () => {
  const view = { width: 1280, height: 800 }
  const card = { width: 300, height: 400 }

  test('opens to the right of the click', () => {
    expect(placeCard({ x: 100, y: 200 }, card, view)).toEqual({ x: 100 + CARD_GAP, y: 200 })
  })

  test('flips to the left near the right edge', () => {
    expect(placeCard({ x: 1200, y: 200 }, card, view)).toEqual({
      x: 1200 - CARD_GAP - card.width,
      y: 200,
    })
  })

  test('clamps inside a viewport too narrow for either side', () => {
    const narrow = { width: 500, height: 800 }
    expect(placeCard({ x: 250, y: 100 }, card, narrow).x).toBe(
      narrow.width - card.width - CARD_MARGIN
    )
    expect(placeCard({ x: 10, y: 100 }, card, narrow).x).toBe(10 + CARD_GAP)
  })

  test('shifts up near the bottom and down near the top', () => {
    expect(placeCard({ x: 100, y: 700 }, card, view).y).toBe(
      view.height - card.height - CARD_MARGIN
    )
    expect(placeCard({ x: 100, y: -50 }, card, view).y).toBe(CARD_MARGIN)
  })

  test('oversized cards pin to the margins', () => {
    const tiny = { width: 200, height: 300 }
    expect(placeCard({ x: 150, y: 150 }, card, tiny)).toEqual({ x: CARD_MARGIN, y: CARD_MARGIN })
  })

  test('result always stays inside the viewport when the card fits', () => {
    for (let x = -20; x <= 1300; x += 37)
      for (let y = -20; y <= 820; y += 41) {
        const at = placeCard({ x, y }, card, view)
        expect(at.x >= CARD_MARGIN && at.x + card.width <= view.width - CARD_MARGIN).toBe(true)
        expect(at.y >= CARD_MARGIN && at.y + card.height <= view.height - CARD_MARGIN).toBe(true)
      }
  })
})

describe('roles and actions', () => {
  const roles = [role(1, '#ff0000', 0n), role(2, '#00ff00', 0n), role(3, '#0000ff', 0n)]

  test('held roles keep server order, free roles are the rest', () => {
    expect(heldRoles(roles, [3, 1]).map(r => r.id)).toEqual([1, 3])
    expect(freeRoles(roles, [3, 1]).map(r => r.id)).toEqual([2])
    expect(heldRoles(roles, [9])).toEqual([])
  })

  const base: ActionInput = {
    signedIn: true,
    self: false,
    siteAdmin: false,
    inServer: true,
    perms: 0n,
    member: { is_admin: false, perms: 0n },
    targetPerms: 0n,
  }
  const admin = (perms: bigint) => ({ is_admin: true, perms })
  const KB = Perm.Kick | Perm.BanMembers

  test('plain members and guests get no controls', () => {
    expect(profileActions(base)).toEqual([])
    expect(profileActions({ ...base, signedIn: false, perms: ALL_PERMS, siteAdmin: true })).toEqual(
      []
    )
    expect(canEditRoles({ ...base, signedIn: false, perms: ALL_PERMS })).toBe(false)
  })

  test('Kick allows kick and Ban allows server ban, never on yourself', () => {
    expect(profileActions({ ...base, perms: KB })).toEqual(['kick', 'server_ban'])
    expect(profileActions({ ...base, perms: Perm.Kick })).toEqual(['kick'])
    expect(profileActions({ ...base, perms: Perm.BanMembers })).toEqual(['server_ban'])
    expect(profileActions({ ...base, perms: KB, member: null })).toEqual(['server_ban'])
    expect(profileActions({ ...base, perms: KB, self: true })).toEqual([])
  })

  test('kick and server ban need strictly more perms than the target', () => {
    const kick = { ...base, perms: KB }
    expect(profileActions({ ...kick, targetPerms: KB })).toEqual([])
    expect(profileActions({ ...kick, member: admin(0n), targetPerms: ALL_PERMS })).toEqual([])
    expect(profileActions({ ...kick, targetPerms: Perm.ManageChannels })).toEqual([])
    const mod = { ...base, perms: KB | Perm.ManageAdmins, targetPerms: KB }
    expect(profileActions(mod)).toEqual(['kick', 'server_ban'])
    const full = { ...base, perms: ALL_PERMS, member: admin(0n), targetPerms: ALL_PERMS }
    expect(profileActions(full)).toEqual(['revoke', 'transfer'])
    expect(profileActions({ ...full, siteAdmin: true })).toEqual([
      'kick',
      'server_ban',
      'timeout',
      'revoke',
      'transfer',
      'site_ban',
    ])
  })

  test('profile resets need the permission, strictly more perms, a member who is not you and a server that shows profiles', () => {
    const mod = { ...base, perms: Perm.ManageProfiles, targetPerms: 0n, profiles: true }
    expect(profileActions(mod)).toEqual(['profile_reset'])
    expect(profileActions({ ...mod, profileLocked: true })).toEqual([
      'profile_reset',
      'profile_unlock',
    ])
    expect(profileActions({ ...mod, profiles: false, profileLocked: true })).toEqual([])
    expect(profileActions({ ...mod, self: true })).toEqual([])
    expect(profileActions({ ...mod, member: null })).toEqual([])
    expect(profileActions({ ...mod, targetPerms: Perm.ManageProfiles })).toEqual([])
    expect(profileActions({ ...mod, perms: KB })).toEqual(['kick', 'server_ban'])
  })

  test('timeouts need the permission, strictly more perms, and a member who is not you', () => {
    const mod = { ...base, perms: Perm.TimeoutMembers, targetPerms: 0n }
    expect(profileActions(mod)).toEqual(['timeout'])
    expect(profileActions({ ...mod, timedOut: true })).toEqual(['timeout', 'untimeout'])
    expect(profileActions({ ...mod, self: true })).toEqual([])
    expect(profileActions({ ...mod, member: null })).toEqual([])
    expect(profileActions({ ...mod, targetPerms: Perm.TimeoutMembers })).toEqual([])
    expect(profileActions({ ...mod, targetPerms: Perm.Kick })).toEqual([])
    expect(profileActions({ ...base, perms: KB, targetPerms: 0n })).toEqual(['kick', 'server_ban'])
  })

  test('promote and transfer never hand out perms you lack, revoke unless it raises', () => {
    const ma = { ...base, perms: Perm.ManageAdmins }
    expect(profileActions(ma)).toEqual([])
    expect(profileActions({ ...ma, perms: ALL_PERMS })).toEqual([
      'kick',
      'server_ban',
      'timeout',
      'promote',
      'transfer',
    ])
    expect(profileActions({ ...ma, siteAdmin: true })).toEqual(['promote', 'transfer', 'site_ban'])
    expect(profileActions({ ...ma, member: admin(0n) })).toEqual([])
    expect(profileActions({ ...ma, perms: ALL_PERMS, member: admin(0n) })).toContain('revoke')
    expect(profileActions({ ...ma, member: admin(Perm.ManageAdmins) })).toEqual([
      'revoke',
      'transfer',
    ])
    const narrow = Perm.ManageAdmins | KB
    expect(profileActions({ ...base, perms: narrow, member: admin(Perm.Kick) })).toEqual([
      'kick',
      'server_ban',
      'revoke',
      'transfer',
    ])
    expect(profileActions({ ...base, perms: narrow, member: admin(Perm.DeleteServer) })).toEqual([
      'kick',
      'server_ban',
    ])
    expect(profileActions({ ...ma, self: true, member: admin(Perm.ManageAdmins) })).toEqual([
      'revoke',
    ])
    expect(profileActions({ ...ma, member: null })).toEqual([])
    const kickAdmin = { ...base, perms: narrow, member: admin(Perm.Kick) }
    expect(profileActions({ ...kickAdmin, targetRolePerms: ALL_PERMS })).toEqual([
      'kick',
      'server_ban',
      'transfer',
    ])
    expect(profileActions({ ...kickAdmin, targetRolePerms: narrow })).toContain('revoke')
    expect(profileActions({ ...kickAdmin, myRolePerms: ALL_PERMS })).toEqual([
      'kick',
      'server_ban',
      'revoke',
    ])
    expect(
      profileActions({
        ...kickAdmin,
        siteAdmin: true,
        targetRolePerms: ALL_PERMS,
        myRolePerms: ALL_PERMS,
      })
    ).toContain('revoke')
  })

  test('role adds stay within your perms, removals need to moderate the member', () => {
    const ma = { ...base, perms: Perm.AssignRoles | Perm.Kick }
    const higher = { ...ma, targetPerms: Perm.AssignRoles | Perm.Kick }
    expect(canEditRoles(ma)).toBe(true)
    expect(canEditRoles({ ...ma, perms: Perm.ManageAdmins | Perm.ManageRoles })).toBe(false)
    expect(canEditRoles({ ...ma, member: null })).toBe(false)
    expect(canEditRoles({ ...base, perms: Perm.Kick })).toBe(false)
    expect(canEditRoles(higher)).toBe(true)
    expect(roleEditable(ma, { perms: 0n, position: 0 }, false)).toBe(true)
    expect(roleEditable(ma, { perms: Perm.Kick | Perm.AssignRoles, position: 0 }, false)).toBe(true)
    expect(roleEditable(ma, { perms: Perm.DeleteServer, position: 0 }, false)).toBe(false)
    expect(roleEditable(higher, { perms: Perm.Kick, position: 0 }, false)).toBe(true)
    expect(roleEditable(higher, { perms: 0n, position: 0 }, true)).toBe(false)
    expect(roleEditable({ ...higher, self: true }, { perms: 0n, position: 0 }, true)).toBe(true)
    expect(roleEditable(ma, { perms: ALL_PERMS, position: 0 }, true)).toBe(true)
    expect(
      roleEditable({ ...base, perms: ALL_PERMS }, { perms: ALL_PERMS, position: 0 }, false)
    ).toBe(true)
    expect(
      roleEditable({ ...base, siteAdmin: true }, { perms: ALL_PERMS, position: 0 }, false)
    ).toBe(true)
    const locked = { ...ma, channelLocked: [7] }
    expect(roleEditable(locked, { id: 7, perms: 0n, position: 0 }, false)).toBe(false)
    expect(roleEditable(locked, { id: 8, perms: 0n, position: 0 }, false)).toBe(true)
    expect(roleEditable(locked, { id: 7, perms: 0n, position: 0 }, true)).toBe(true)
    const denies = { ...ma, self: true, channelDenies: [7] }
    expect(roleEditable(denies, { id: 7, perms: 0n, position: 0 }, true)).toBe(false)
    expect(roleEditable(denies, { id: 8, perms: 0n, position: 0 }, true)).toBe(true)
    expect(roleEditable(denies, { id: 7, perms: 0n, position: 0 }, false)).toBe(true)
    expect(
      roleEditable({ ...denies, siteAdmin: true }, { id: 7, perms: 0n, position: 0 }, true)
    ).toBe(true)
  })

  test('site ban only for site admins, and outside servers only that', () => {
    expect(profileActions({ ...base, siteAdmin: true })).toEqual(['site_ban'])
    expect(profileActions({ ...base, siteAdmin: true, self: true })).toEqual([])
    expect(
      profileActions({ ...base, inServer: false, member: null, perms: ALL_PERMS, siteAdmin: true })
    ).toEqual(['site_ban'])
    expect(canEditRoles({ ...base, inServer: false, member: null, perms: ALL_PERMS })).toBe(false)
  })
})

describe('server join line', () => {
  test('shows Joined with the server display name in any server, rchat included', () => {
    expect(serverJoinLine('club', 'The Club', true, 200)).toEqual({
      label: 'Joined The Club',
      name: 'The Club',
      joinedAt: 200,
    })
    expect(serverJoinLine('rchat', 'RChat', true, 100)?.label).toBe('Joined RChat')
  })

  test('falls back to the server id and waits for the date while loading', () => {
    expect(serverJoinLine('club', null, true, undefined)).toEqual({
      label: 'Joined club',
      name: 'club',
      joinedAt: null,
    })
    expect(serverJoinLine('club', '', true, null)?.name).toBe('club')
  })

  test('is hidden for dms and for people who are not members', () => {
    expect(serverJoinLine(null, null, true, 5)).toBeNull()
    expect(serverJoinLine('club', 'The Club', false, 5)).toBeNull()
  })

  test('trusts the fetched profile over the live member cache, and never waits forever', () => {
    const joined = { member: { joined_at: 5 } as NonNullable<Profile['member']> }
    expect(joinedServer(true, null, false)).toBe(true)
    expect(joinedServer(false, null, false)).toBe(false)
    expect(joinedServer(true, { member: null }, false)).toBe(false)
    expect(joinedServer(false, joined, false)).toBe(true)
    expect(joinedServer(true, null, true)).toBe(false)
    expect(joinedServer(true, joined, true)).toBe(true)
  })
})

describe('a profile the viewer may not see', () => {
  test('says so without claiming the account is gone', () => {
    expect(HIDDEN_PROFILE).toBe("This profile isn't available.")
  })
})
