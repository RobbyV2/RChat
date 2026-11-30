import { describe, expect, test } from 'bun:test'
import {
  ADMIN_PERM_ITEMS,
  PROFANITY_TARGETS,
  adminMask,
  canChangeRole,
  canRevoke,
  canSetAdminPerms,
  roleDeleteBlock,
  roleDenyEscapes,
  roleEditBlock,
  canDeleteChannel,
  canGrant,
  canModerate,
  canPromote,
  canTransferTo,
  charCount,
  counterFrom,
  expiryText,
  mediaError,
  memberPerms,
  passwordDone,
  passwordPrompt,
  profanityTargetLocked,
  profanityTargetOn,
  strictFileNamesLocked,
  sameOriginImage,
  serverInitial,
} from '../rules'
import { ALL_PERMS, hasPerm, Perm, type Channel, type ChannelPerm } from '../types'

const ch = (id: number, kind: Channel['kind']): Channel => ({
  id,
  name: `c${id}`,
  kind,
  slowmode_seconds: 0,
  category_id: null,
  my_perms: null,
  topic: null,
})

describe('canDeleteChannel', () => {
  test('mirrors the server rule', () => {
    const text = ch(1, 'text')
    const voice = ch(2, 'voice')
    expect(canDeleteChannel([text], text)).toBe(false)
    expect(canDeleteChannel([text, voice], text)).toBe(false)
    expect(canDeleteChannel([text, voice], voice)).toBe(true)
    expect(canDeleteChannel([voice], voice)).toBe(false)
    expect(canDeleteChannel([text, ch(3, 'text')], text)).toBe(true)
  })
})

describe('memberPerms', () => {
  const roles = [
    { id: 1, perms: Perm.Kick },
    { id: 2, perms: Perm.ManageChannels },
  ]
  const row = (is_admin: boolean, perms: bigint, role_ids: number[] = []) => ({
    is_admin,
    perms,
    role_ids,
  })

  test('mirrors the server: admin perms 0 means all, roles only for non-admins', () => {
    expect(memberPerms(null, roles)).toBe(0n)
    expect(memberPerms(undefined, roles)).toBe(0n)
    expect(memberPerms(row(true, 0n, [2]), roles)).toBe(ALL_PERMS)
    expect(memberPerms(row(true, Perm.Kick, [2]), roles)).toBe(Perm.Kick)
    expect(memberPerms(row(false, 0n, [1, 2]), roles)).toBe(Perm.Kick | Perm.ManageChannels)
    expect(memberPerms(row(false, ALL_PERMS, [3]), roles)).toBe(0n)
  })
})

describe('Manage reports', () => {
  test('is included in the full permission mask', () => {
    expect(Perm.ManageReports).toBe(512n)
    expect(hasPerm(ALL_PERMS, Perm.ManageReports)).toBe(true)
    expect(memberPerms({ is_admin: true, perms: 0n, role_ids: [] }, [])).toBe(ALL_PERMS)
    expect(adminMask(0n)).toBe(ALL_PERMS)
    expect(adminMask(Perm.Kick | Perm.ManageReports)).toBe(516n)
    expect(ADMIN_PERM_ITEMS.find(p => p.bit === Perm.ManageReports)).toEqual({
      label: 'Manage reports',
      bit: Perm.ManageReports,
      hint: 'See and act on reports in this server',
    })
  })
})

describe('Reset server profiles', () => {
  test('is a permission of its own in the full mask', () => {
    expect(Perm.ManageProfiles).toBe(65536n)
    expect(ALL_PERMS & Perm.ManageProfiles).toBe(Perm.ManageProfiles)
    expect(adminMask(Perm.Kick)).toBe(Perm.Kick)
    expect(ADMIN_PERM_ITEMS.find(p => p.bit === Perm.ManageProfiles)).toEqual({
      label: 'Reset server profiles',
      bit: Perm.ManageProfiles,
      hint: "Clear and lock other members' server profiles",
    })
  })
})

test('the admin editor offers each management permission exactly once', () => {
  const bits = ADMIN_PERM_ITEMS.map(p => p.bit)
  expect(new Set(bits).size).toBe(bits.length)
  expect(bits.reduce((mask, bit) => mask | bit, 0n)).toBe(ALL_PERMS)
  expect(bits).not.toContain(Perm.CreateInvites)
})

describe('canModerate', () => {
  test('needs a strict superset of the target perms', () => {
    const kick = Perm.Kick
    const channels = Perm.ManageChannels
    expect(canModerate(kick, false, 0n)).toBe(true)
    expect(canModerate(kick, false, kick)).toBe(false)
    expect(canModerate(kick, false, ALL_PERMS)).toBe(false)
    expect(canModerate(kick, false, channels)).toBe(false)
    expect(canModerate(kick | channels, false, channels)).toBe(true)
    expect(canModerate(kick | channels, false, kick)).toBe(true)
    expect(canModerate(ALL_PERMS, false, ALL_PERMS)).toBe(false)
    expect(canModerate(ALL_PERMS, false, ALL_PERMS & ~channels)).toBe(true)
  })

  test('site admins bypass the rule', () => {
    expect(canModerate(ALL_PERMS, true, ALL_PERMS)).toBe(true)
  })
})

describe('granting perms', () => {
  const ma = Perm.ManageAdmins
  const kick = Perm.Kick
  test('grants stay within your own perms', () => {
    expect(canGrant(ma | kick, false, kick)).toBe(true)
    expect(canGrant(ma | kick, false, ma | kick)).toBe(true)
    expect(canGrant(ma | kick, false, Perm.DeleteServer)).toBe(false)
    expect(canGrant(ma, false, 1n << 17n)).toBe(true)
    expect(canGrant(0n, true, ALL_PERMS)).toBe(true)
    expect(adminMask(0n)).toBe(ALL_PERMS)
    expect(adminMask(kick | (1n << 17n))).toBe(kick)
    expect(canPromote(ma | kick, false)).toBe(false)
    expect(canPromote(ALL_PERMS, false)).toBe(true)
    expect(canPromote(ma, true)).toBe(true)
    expect(canTransferTo(ma | kick, false, 0n)).toBe(false)
    expect(canTransferTo(ma | kick, false, kick)).toBe(true)
    expect(canTransferTo(ma, false, kick)).toBe(false)
  })

  test('assigning grants the role, taking it away moderates the member', () => {
    const del = Perm.DeleteServer
    expect(canChangeRole(ma | kick, false, kick, false, false, 0n)).toBe(true)
    expect(canChangeRole(ma | kick, false, ma | kick, false, false, 0n)).toBe(true)
    expect(canChangeRole(ma | kick, false, del, false, false, 0n)).toBe(false)
    expect(canChangeRole(ma | kick, false, 0n, false, false, ALL_PERMS)).toBe(true)
    expect(canChangeRole(ALL_PERMS, false, ALL_PERMS, false, false, 0n)).toBe(true)
    expect(canChangeRole(ma | kick, false, 0n, true, false, ma | kick)).toBe(false)
    expect(canChangeRole(ma | kick, false, ALL_PERMS, true, false, kick)).toBe(true)
    expect(canChangeRole(ma | kick, false, ALL_PERMS, true, true, ALL_PERMS)).toBe(true)
    expect(canChangeRole(ma, true, ALL_PERMS, false, false, ALL_PERMS)).toBe(true)
    expect(canChangeRole(ma, true, ALL_PERMS, true, false, ALL_PERMS)).toBe(true)
    expect(canChangeRole(ma | kick, false, 0n, false, false, 0n, true)).toBe(false)
    expect(canChangeRole(ma | kick, false, 0n, true, false, 0n, true)).toBe(false)
    expect(canChangeRole(ma | kick, false, 0n, true, true, ALL_PERMS, true)).toBe(false)
    expect(canChangeRole(ma | kick, false, 0n, true, true, ALL_PERMS)).toBe(true)
    expect(canChangeRole(ma, true, 0n, false, false, 0n, true)).toBe(true)
    expect(canChangeRole(ma, true, 0n, true, true, 0n, true)).toBe(true)
  })

  test('revoking admin or giving it up never raises anyone above the actor', () => {
    const del = Perm.DeleteServer
    expect(canRevoke(ma | kick, false, kick, ALL_PERMS)).toBe(false)
    expect(canRevoke(ma | kick, false, kick, ma | kick)).toBe(true)
    expect(canRevoke(ma | kick, false, 0n, ALL_PERMS)).toBe(false)
    expect(canRevoke(ma | kick, false, del, 0n)).toBe(false)
    expect(canRevoke(ma | kick, false, kick, 0n)).toBe(true)
    expect(canRevoke(ALL_PERMS, false, kick, ALL_PERMS)).toBe(true)
    expect(canRevoke(ma, true, kick, ALL_PERMS)).toBe(true)
    expect(canTransferTo(ma | kick, false, kick, ALL_PERMS)).toBe(false)
    expect(canTransferTo(ma | kick, false, kick, kick)).toBe(true)
    expect(canTransferTo(ma, true, 0n, ALL_PERMS)).toBe(true)
  })

  test('editing or deleting a role needs its perms and every holder below you', () => {
    const limits = { held_above: [2], channel_grants: [3], channel_denies: [4] }
    const role = (id: number, perms: bigint = kick) => ({ id, perms, position: 0 })
    expect(roleEditBlock(ma | kick, false, role(1), limits)).toBeNull()
    expect(roleEditBlock(ma | kick, false, role(1, Perm.DeleteServer), limits)).toContain(
      "permissions you don't have"
    )
    expect(roleEditBlock(ma | kick, false, role(2), limits)).toContain("can't moderate")
    expect(roleEditBlock(ma | kick, false, role(3), limits)).toBeNull()
    expect(roleEditBlock(ma | kick, false, role(4), limits)).toBeNull()
    expect(roleDeleteBlock(ma | kick, false, role(4), limits)).toBe(
      'This role limits access to a channel. Deleting it would widen that access, so it needs Manage channels.'
    )
    expect(roleDeleteBlock(ma | kick, false, role(2), limits)).toContain("can't moderate")
    expect(roleDeleteBlock(ma | kick, false, role(1), limits)).toBeNull()
    expect(roleEditBlock(ma | kick, false, role(2))).toBeNull()
    expect(roleEditBlock(ma, true, role(2, ALL_PERMS), limits)).toBeNull()
    expect(roleDeleteBlock(ma, true, role(4, ALL_PERMS), limits)).toBeNull()
  })

  test('admin perms change only within yours, and an owner’s only by an owner', () => {
    const del = Perm.DeleteServer
    expect(canSetAdminPerms(ma | kick, false, 0n, ALL_PERMS & ~kick)).toBe(false)
    expect(canSetAdminPerms(ALL_PERMS, false, 0n, ALL_PERMS & ~kick)).toBe(true)
    expect(canSetAdminPerms(ma | kick, false, del | kick, del)).toBe(false)
    expect(canSetAdminPerms(ma | kick, false, del, del | kick)).toBe(false)
    expect(canSetAdminPerms(ma | kick, false, del, kick)).toBe(false)
    expect(canSetAdminPerms(ma | kick, false, kick, 0n)).toBe(false)
    expect(canSetAdminPerms(ma | kick, false, kick, ma | kick)).toBe(true)
    expect(canSetAdminPerms(ma, true, kick, 0n)).toBe(true)
  })
})

describe('roleDenyEscapes', () => {
  // A rule as an older server sends it: the three flags, without its masks.
  const rule = (subject: string, view: boolean, send: boolean, history = true) =>
    ({
      subject,
      can_view: view,
      can_send: send,
      can_read_history: history,
    }) as ChannelPerm
  const text = { kind: 'text' as const }
  const voice = { kind: 'voice' as const }
  test('a role deny without the matching restriction can be escaped by rejoining', () => {
    expect(roleDenyEscapes(text, [])).toBe(false)
    expect(roleDenyEscapes(text, [rule('r:1', true, true)])).toBe(false)
    expect(roleDenyEscapes(text, [rule('r:1', false, false)])).toBe(true)
    expect(roleDenyEscapes(text, [rule('r:1', true, false)])).toBe(true)
    expect(roleDenyEscapes(text, [rule('r:1', true, true, false)])).toBe(true)
    expect(roleDenyEscapes(text, [rule('u:bob', false, false)])).toBe(false)
    expect(roleDenyEscapes({ ...text, restrict_send: true }, [rule('r:1', true, false)])).toBe(
      false
    )
    expect(roleDenyEscapes({ ...text, restrict_send: true }, [rule('r:1', false, false)])).toBe(
      true
    )
    expect(roleDenyEscapes({ ...text, restrict_view: true }, [rule('r:1', false, false)])).toBe(
      false
    )
    expect(roleDenyEscapes(voice, [rule('r:1', true, false, false)])).toBe(false)
    expect(roleDenyEscapes(voice, [rule('r:1', false, false)])).toBe(true)
  })
})

describe('serverInitial', () => {
  test('uses the first grapheme', () => {
    expect(serverInitial('  party')).toBe('P')
    expect(serverInitial('😀 party')).toBe('😀')
    expect(serverInitial('👩‍💻 devs')).toBe('👩‍💻')
    expect(serverInitial('éclair')).toBe('É')
    expect(serverInitial('   ')).toBe('?')
  })
})

describe('charCount', () => {
  test('counts code points, not UTF-16 units', () => {
    expect(charCount('😀😀')).toBe(2)
    expect(charCount('abc')).toBe(3)
  })
})

describe('counterFrom', () => {
  test('the counter shows for the last 500 characters, or the last quarter of short limits', () => {
    expect(counterFrom(4000)).toBe(3500)
    expect(counterFrom(200)).toBe(150)
    expect(counterFrom(10)).toBe(8)
    expect(counterFrom(1)).toBe(1)
  })
})

describe('sameOriginImage', () => {
  const base = 'https://chat.example/s/rchat/1/'
  const origins = ['https://chat.example']
  test('only same-origin http(s) sources load', () => {
    expect(sameOriginImage('/api/media/abc', base, origins)).toBe(true)
    expect(sameOriginImage('https://chat.example/x.png', base, origins)).toBe(true)
    expect(sameOriginImage('https://evil.example/x.png', base, origins)).toBe(false)
    expect(sameOriginImage('//evil.example/x.png', base, origins)).toBe(false)
    expect(sameOriginImage('data:image/png;base64,AAAA', base, origins)).toBe(false)
    expect(sameOriginImage(undefined, base, origins)).toBe(false)
    expect(sameOriginImage('http://[bad', base, origins)).toBe(false)
  })
})

describe('expiryText', () => {
  test('a freshly posted one-day file reads 1 day, not 24 hours', () => {
    expect(expiryText(86400)).toBe('Expires in 1 day')
    expect(expiryText(86390)).toBe('Expires in 1 day')
    expect(expiryText(84600)).toBe('Expires in 1 day')
    expect(expiryText(84500)).toBe('Expires in 23 hours')
  })

  test('picks the largest unit that rounds to at least one', () => {
    expect(expiryText(7 * 86400)).toBe('Expires in 7 days')
    expect(expiryText(3600)).toBe('Expires in 1 hour')
    expect(expiryText(3599)).toBe('Expires in 1 hour')
    expect(expiryText(90)).toBe('Expires in 2 minutes')
    expect(expiryText(59.6)).toBe('Expires in 1 minute')
    expect(expiryText(12)).toBe('Expires in 12 seconds')
    expect(expiryText(0)).toBe('Expired')
  })
})

describe('mediaError', () => {
  const named = (name: string) => Object.assign(new Error('Permission denied'), { name })
  test('maps permission and device errors to friendly text', () => {
    expect(mediaError(named('NotAllowedError'), 'microphone', 'join voice').message).toBe(
      'Allow microphone access to join voice'
    )
    expect(mediaError(named('NotFoundError'), 'camera', 'turn on video').message).toBe(
      'No camera found'
    )
    expect(mediaError(named('NotReadableError'), 'microphone', 'call').message).toBe(
      'Your microphone is busy in another app'
    )
  })

  test('keeps other errors as they are', () => {
    const other = named('AbortError')
    expect(mediaError(other, 'microphone', 'call')).toBe(other)
    expect(mediaError('boom', 'microphone', 'call').message).toBe('boom')
  })
})

describe('passwordPrompt', () => {
  const values = (p: ReturnType<typeof passwordPrompt>) => p.choices.map(c => c.value)

  test('names the change and defaults to keeping everyone', () => {
    expect(passwordPrompt(false, 'pw', true, false).title).toBe('Set Password')
    expect(passwordPrompt(true, 'pw', true, false).title).toBe('Change Password')
    const clear = passwordPrompt(true, '', true, false)
    expect([clear.title, clear.confirm]).toEqual(['Clear Password', 'Clear'])
    expect(clear.body).toBe(
      'Anyone will be able to join with the server name. All other passwords are revoked.'
    )
    expect(passwordPrompt(true, '', true, false, true).body).toBe(
      'The server stays password protected. New people need one of the other passwords.'
    )
    expect(values(clear)).toEqual(['keep', 'remove'])
    expect(clear.choices.map(c => c.danger)).toEqual([false, true])
  })

  test('says what the server becomes on this site when the password goes', () => {
    const line = 'Only members will be able to open it. Nobody new can join.'
    expect(passwordPrompt(true, '', true, false, false, line).body).toBe(
      `${line} All other passwords are revoked.`
    )
    expect(passwordPrompt(true, 'pw', true, false, false, line).body).toBe(
      'Joining will require the new password.'
    )
  })

  test('hides removal without the kick permission', () => {
    expect(values(passwordPrompt(true, 'pw', false, false))).toEqual(['keep'])
  })

  test('explains who stays', () => {
    const change = passwordPrompt(true, 'pw', true, false)
    expect(change.choices[0].detail).toBe(
      'Current members stay. Guests who entered the old password lose access unless you also keep guest access.'
    )
    expect(change.choices[1].detail).toBe(
      'Other members are removed, not banned, and can rejoin with the new password. Guests who entered the old password lose access. Members with equal or higher permissions stay.'
    )
    expect(passwordPrompt(false, 'pw', true, false).choices[0].detail).toBe('Current members stay.')
    expect(passwordPrompt(true, '', true, true).choices[1].detail).toBe(
      'Other members are removed, not banned, and can rejoin.'
    )
  })
})

describe('passwordDone', () => {
  test('summarizes the counts', () => {
    expect(passwordDone('Change', 'keep', 0, 4)).toBe('Password changed. Everyone stayed.')
    expect(passwordDone('Set', 'remove', 3, 1)).toBe(
      'Password set. Removed 3 members. 1 member with equal or higher permissions stayed.'
    )
    expect(passwordDone('Clear', 'remove', 1, 0)).toBe('Password cleared. Removed 1 member.')
    expect(passwordDone('Change', 'remove', 0, 2)).toBe(
      'Password changed. No one was removed. 2 members with equal or higher permissions stayed.'
    )
  })
})

describe('profanity targets', () => {
  const all = {
    messages: true,
    links: true,
    usernames: true,
    server_names: true,
    channel_names: true,
    role_names: true,
    file_names: true,
    bios: true,
    channel_topics: true,
    category_names: true,
  }

  test('lists every target once', () => {
    expect(PROFANITY_TARGETS.map(t => t.key as string).sort()).toEqual(Object.keys(all).sort())
  })

  test('reads stored values and defaults missing ones on', () => {
    const settings = { profanity_filter: true, profanity_targets: { ...all, role_names: false } }
    expect(profanityTargetOn(settings, 'role_names')).toBe(false)
    expect(profanityTargetOn(settings, 'messages')).toBe(true)
    expect(profanityTargetOn({ profanity_filter: true }, 'file_names')).toBe(true)
  })

  test('locks every target while the filter is off and links while messages are off', () => {
    for (const { key } of PROFANITY_TARGETS) {
      expect(profanityTargetLocked({ profanity_filter: false, profanity_targets: all }, key)).toBe(
        true
      )
      expect(profanityTargetLocked({ profanity_filter: true, profanity_targets: all }, key)).toBe(
        false
      )
    }
    const noMessages = { profanity_filter: true, profanity_targets: { ...all, messages: false } }
    expect(profanityTargetLocked(noMessages, 'links')).toBe(true)
    expect(profanityTargetLocked(noMessages, 'messages')).toBe(false)
    expect(profanityTargetLocked(noMessages, 'usernames')).toBe(false)
  })

  test('strict file names matter only while the filter checks file names', () => {
    expect(strictFileNamesLocked({ profanity_filter: true, profanity_targets: all })).toBe(false)
    expect(strictFileNamesLocked({ profanity_filter: true })).toBe(false)
    expect(strictFileNamesLocked({ profanity_filter: false, profanity_targets: all })).toBe(true)
    expect(
      strictFileNamesLocked({
        profanity_filter: true,
        profanity_targets: { ...all, file_names: false },
      })
    ).toBe(true)
  })
})
