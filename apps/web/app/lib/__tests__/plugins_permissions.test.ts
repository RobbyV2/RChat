import { describe, expect, test } from 'bun:test'
import { publicSuffixes, risk } from '../plugins/perm_text'
import { covers, needsMirror, permissionIssues, updatePermissions } from '../plugins/permissions'
import { summaryLine } from '../plugins/summary'
import { matchesAppRequirement, packageVersion, satisfiesVersion } from '../packages/version'
import vectors from './fixtures/plugins_vectors.json'

const shared = publicSuffixes(['com', 'co.uk'])

describe('plugin permissions', () => {
  test('one rule covers manifest requirements, requests and updates', () => {
    for (const c of vectors.cover) expect(c.requested.every(p => covers(c.granted, p))).toBe(c.want)
    for (const c of vectors.sets)
      expect(JSON.stringify(permissionIssues(c, shared))).toBe(JSON.stringify(c.want))
    for (const c of vectors.updates) expect(updatePermissions(c.granted, c)).toEqual(c.want)
    expect(covers(['net:*'], 'net:*.0.0.1')).toBe(false)
    expect(covers(['constructor'], 'constructor')).toBe(false)
    expect(permissionIssues({ required: ['net:*.co.uk'], optional: [] }, shared)).toHaveLength(1)
  })

  test('watch includes a click read, never file or secret access', () => {
    expect(risk('clipboard:write')).toBe('M')
    expect(covers(['clipboard:watch'], 'clipboard:read')).toBe(true)
    expect(covers(['clipboard:read'], 'clipboard:watch')).toBe(false)
    for (const p of ['clipboard:files', 'clipboard:secrets']) {
      expect(covers(['clipboard:watch'], p)).toBe(false)
      expect(permissionIssues({ required: [p], optional: ['clipboard:watch'] }, shared)).toEqual([
        { kind: 'needs', perm: p, needs: 'clipboard:read' },
      ])
      expect(
        permissionIssues({ required: ['clipboard:watch'], optional: [p] }, shared)
      ).toHaveLength(0)
    }
    expect(summaryLine(['clipboard:secrets', 'signals'])).toBe(
      'Can read secrets on your clipboard and pass them on to other people'
    )
  })

  test('a new package or rollback must earn trust again', () => {
    const required = ['clipboard:watch', 'clipboard:history', 'clipboard:secrets']
    expect(updatePermissions(required, { required, optional: [] })).toEqual({
      held: true,
      added: required,
      dropped: [],
    })
    expect(updatePermissions(required, { required: [], optional: required })).toEqual({
      held: false,
      added: [],
      dropped: required,
    })
    const granted = ['act:calls', 'media:effects']
    expect(
      updatePermissions(granted, { required: [], optional: ['media:effects', 'act:calls'] })
    ).toEqual({ held: false, added: [], dropped: [] })
    expect(needsMirror(['ui:slots', 'read:settings'])).toBe(false)
    expect(needsMirror(['read:settings', 'signals'])).toBe(true)
    expect(needsMirror(['clipboard:read'])).toBe(true)
    expect(needsMirror(['clipboard:write'])).toBe(true)
  })
})

test('dependency versions and prerelease bounds', () => {
  expect(matchesAppRequirement('1.2.3', '1.x')).toBe(true)
  expect(matchesAppRequirement('1.2.3', '1.2.x')).toBe(true)
  expect(matchesAppRequirement('1.2.3', '1.3.x')).toBe(false)
  expect(matchesAppRequirement('1.2.3-alpha', '1.x')).toBe(false)
  expect(matchesAppRequirement('1.2.3', '01.x')).toBe(false)
  expect(satisfiesVersion('1.2.3', '1.x')).toBe(false)
  for (const c of vectors.ranges) expect(satisfiesVersion(c.v, c.r)).toBe(c.want)
  expect(
    satisfiesVersion('1.2.3-beta.99999999999999999999', '>1.2.3-beta.99999999999999999998')
  ).toBe(true)
  expect(satisfiesVersion('1.2.3+linux', '=1.2.3')).toBe(true)
  for (const v of ['0.1', '01.0.1', '0.1.1-01', '0.1.1-..', '0.1.1-_', '0.1.1+'])
    expect(packageVersion(v)).toBeNull()
})
