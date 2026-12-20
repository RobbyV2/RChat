import { describe, expect, test } from 'bun:test'
import {
  accountPreference,
  accountSelection,
  approval,
  authorizationHandle,
  automaticDecision,
  checkedReturn,
  joinPicks,
  logoutHandle,
} from '../identity/authorization'
import { deepLinkTarget } from '../deep_links'

describe('application authorization', () => {
  test('only an issuer request handle opens consent, including a shell link', () => {
    const handle = 'rcs_' + 'aB_0-'.repeat(8) + 'uVw'
    const path = '/authorize/' + handle
    expect(authorizationHandle(path + '/')).toBe(handle)
    expect(
      authorizationHandle(
        deepLinkTarget('rchat://chat.example' + path, 'https://chat.example')?.path
      )
    ).toBe(handle)
    for (const invalid of [
      undefined,
      '/',
      path + 'x',
      path.substring(0, path.length - 1),
      path + '?approve=1',
      path + '/next',
      path.replace('rcs_', 'rca_'),
    ])
      expect(authorizationHandle(invalid)).toBeNull()
  })
  test('hints never create accounts or let an app silently switch them', () => {
    const users = ['alice', 'bob']
    expect(accountSelection(users, 'alice', 'mallory', null)).toMatchObject({
      selected: 'alice',
      mustChoose: true,
    })
    expect(accountSelection(users, 'alice', 'bob', 'alice')).toMatchObject({
      selected: 'bob',
      mustChoose: true,
    })
    expect(accountSelection(users, 'alice', null, 'bob')).toMatchObject({
      selected: 'bob',
      users: ['bob', 'alice'],
      mustChoose: false,
    })
    expect(accountSelection([], undefined, 'bob', 'bob').selected).toBeUndefined()
    expect(accountPreference('https://a', 'one')).not.toBe(accountPreference('https://b', 'one'))
    expect(accountPreference('https://a', 'one')).not.toBe(accountPreference('https://a', 'two'))
  })
  test('only covered requests without interaction can continue automatically', () => {
    const request = {
      prompts: [],
      scopes: ['openid', 'profile', 'servers', 'servers.join'],
      selected_servers: ['events'],
      join_servers: ['news'],
      covered: true,
      reauthenticate: false,
    }
    expect(automaticDecision(request, true, false)).toEqual({
      approve: true,
      scopes: request.scopes,
      servers: ['events'],
      joins: ['news'],
    })
    for (const change of [
      { prompts: ['consent'] },
      { prompts: ['login'] },
      { prompts: ['select_account'] },
      { scopes: ['admin'] },
      { scopes: ['webhook.incoming'] },
      { covered: false },
      { reauthenticate: true },
    ])
      expect(automaticDecision({ ...request, ...change }, true, false)).toBeNull()
    expect(automaticDecision(request, true, true)).toBeNull()
    expect(automaticDecision(request, false, false)).toBeNull()
    expect(
      automaticDecision({ ...request, prompts: ['none'], covered: false }, true, true)
        ?.select_account
    ).toBe(true)
    expect(automaticDecision({ ...request, prompts: ['none'] }, false, false)?.approve).toBe(true)
  })
  test('unnamed joins can be narrowed but a missing pick never widens access', () => {
    expect(joinPicks('a, b\nc, a')).toEqual(['a', 'b', 'c'])
    for (const text of ['', 'a/b', 'a,b,c,d,e,f', 'abc!']) expect(joinPicks(text)).toBeNull()
    const choice = {
      scopes: ['openid', 'profile', 'servers.join'],
      servers: ['events'],
      webhook: { server: 'events', channel: 42 },
    }
    expect(() => approval(choice, null, false)).toThrow()
    expect(approval(choice, ['news'], true)).toEqual({
      approve: true,
      scopes: choice.scopes,
      joins: ['news'],
      remember_account: true,
    })
    expect(
      approval({ ...choice, scopes: ['openid', 'profile'] }, ['news'], false).joins
    ).toBeUndefined()
    expect(approval(choice, [], false).joins).toEqual([])
  })
  test('a return must match the displayed host and use a supported scheme', () => {
    for (const [address, host] of [
      ['https://app.example/c?state=A', 'app.example'],
      ['com.example.app:/oauth', 'com.example.app'],
      ['http://127.0.0.1:4111/c', '127.0.0.1'],
    ])
      expect(checkedReturn(address, host)).toBe(address)
    for (const address of [
      'javascript:alert(1)',
      'https://changed.example',
      'http://app.example',
      'https://app.example#x',
      'https://alice@app.example',
    ])
      expect(() => checkedReturn(address, 'app.example')).toThrow()
  })
})

test('application sign-out only opens on its own one-use handle', () => {
  const handle = 'rcs_' + 'a'.repeat(43)
  const page = '/logout/' + handle
  expect(logoutHandle(page)).toBe(handle)
  expect(logoutHandle(page + '/')).toBe(handle)
  for (const path of ['/authorize/' + handle, '/logout/', page + '?approve=1', page + '/decision'])
    expect(logoutHandle(path)).toBeNull()
})
