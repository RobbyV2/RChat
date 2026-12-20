import { describe, expect, test } from 'bun:test'
import { registerAppActions } from '../actions'
import { actionById, allActions, defineAction } from '../actions/registry'
import { registerFxActions } from '../actions/fx'
import { commandAction } from '../actions/server_commands'
import { testAccount } from './test_account'
import {
  hiddenNames,
  hiddenValues,
  loggedArgs,
  type LogStep,
  stepPolicy,
} from '../command_log/policy'
import { HIDDEN } from '../command_log/redact'

const steps: LogStep[] = [
  { name: 'member', kind: 'choice', label: 'carol' },
  { name: 'reason', kind: 'text' },
  { name: 'ok', kind: 'confirm' },
  { name: 'note', kind: 'text', log: 'keep' },
]
const args = { member: 'u:carol', reason: 'spam', ok: '1', note: 'first warning' }

describe('policies', () => {
  test('text fails safe, choices keep their label, confirms are omitted', () => {
    expect(stepPolicy('text')).toBe('hide')
    expect(stepPolicy('text', 'keep')).toBe('keep')
    expect(stepPolicy('choice')).toBe('keep')
    expect(stepPolicy('confirm')).toBe('omit')
    expect(stepPolicy('choice', 'hide')).toBe('hide')
    expect(stepPolicy('confirm', 'keep')).toBe('keep')
  })

  test('user, duration and date steps keep', () => {
    expect(stepPolicy('user')).toBe('keep')
    expect(stepPolicy('duration')).toBe('keep')
    expect(stepPolicy('date')).toBe('keep')
  })

  test('logged args follow the policies; a secret action keeps none', () => {
    expect(loggedArgs(steps, args, false)).toEqual([
      { name: 'member', value: 'carol' },
      { name: 'reason', value: HIDDEN },
      { name: 'note', value: 'first warning' },
    ])
    expect(loggedArgs(steps, args, true)).toEqual([])
  })

  test('a step that was never answered is not logged', () => {
    expect(loggedArgs(steps, { member: 'u:carol' }, false)).toEqual([
      { name: 'member', value: 'carol' },
    ])
    expect(loggedArgs([{ name: 'toString', kind: 'text', log: 'keep' }], {}, false)).toEqual([])
  })

  test('a kept choice without a label keeps its value', () => {
    expect(loggedArgs([{ name: 'for', kind: 'duration' }], { for: '1h' }, false)).toEqual([
      { name: 'for', value: '1h' },
    ])
  })

  test('server-command text is always hidden, whatever the server declares', () => {
    const command: LogStep[] = [
      { name: 'code', kind: 'text', log: 'keep' },
      { name: 'who', kind: 'user', label: 'bob' },
    ]
    expect(loggedArgs(command, { code: 'sk-123456', who: 'u:bob' }, false, true)).toEqual([
      { name: 'code', value: HIDDEN },
      { name: 'who', value: 'bob' },
    ])
    expect(hiddenNames(command, { code: 'sk-123456', who: 'u:bob' }, false, true)).toEqual(['code'])
    expect(hiddenNames(command, { code: 'sk-123456', who: 'u:bob' }, false)).toEqual([])
  })

  test('the values a reply must not echo: hidden and omitted ones of 4 or more characters', () => {
    expect(hiddenNames(steps, args, false)).toEqual(['reason', 'ok'])
    expect(hiddenValues(steps, args, false)).toEqual(['spam'])
    expect(hiddenValues(steps, { ...args, reason: 'no' }, false)).toEqual([])
    expect(hiddenValues(steps, { reason: '😀😀😀' }, false)).toEqual([])
    expect(hiddenValues(steps, { reason: '😀😀😀😀' }, false)).toEqual(['😀😀😀😀'])
  })

  test('a secret action hides every argument', () => {
    expect(hiddenNames(steps, args, true)).toEqual(['member', 'reason', 'ok', 'note'])
    expect(hiddenValues(steps, args, true)).toEqual(['u:carol', 'spam', 'first warning'])
  })
})

test('built-in and runtime actions declare every text policy and sensitive operation', () => {
  registerAppActions()
  const acct = testAccount('logpolicy')
  const effects = registerFxActions(
    { scope: () => ({ account: acct }) } as never,
    {} as never,
    () => {}
  )
  const command = commandAction(
    {
      name: 'example',
      description: 'Example',
      channels: null,
      args: (['text', 'member', 'number', 'channel', 'choice'] as const).map(kind => ({
        name: kind,
        kind,
        required: true,
        min: null,
        max: null,
        options: kind === 'choice' ? ['a', 'b'] : [],
      })),
    },
    {
      acct,
      place: 'hostedServer:example',
      server: 'example',
      channel: '1',
      here: () => true,
      at: {
        side: 'hosted',
        list: async () => [],
        run: async () => ({ ok: true, text: '', jump: null }),
        members: () => null,
        channels: () => [],
        open: () => {},
      },
    }
  )
  const remove = defineAction(command)
  try {
    expect(actionById(command.id)).toBe(command)
    expect(actionById('fx.motion')).not.toBeUndefined()
    const missing = allActions().flatMap(a =>
      (a.args ?? []).flatMap(step =>
        step.kind === 'text' && !step.log ? [a.id + '.' + step.name] : []
      )
    )
    expect(missing).toEqual([])
    const sensitive = [
      'sso.link',
      'sso.unlink',
      'sign_in_unlink',
      'admin_new_password',
      'admin_remove_phrase',
      'admin.reset_two_factor',
      'two_factor.setup',
      'two_factor.recovery_codes',
      'two_factor.off',
      'devices.forget_all',
      'devices.forget',
      'devices.forget_others',
      'e2ee_approve_device',
      'e2ee_backup_keys',
      'e2ee_phrase_approve',
      'e2ee_export_keys',
      'e2ee_import_keys',
      'e2ee_forget_keys',
      'e2ee_new_key',
      'e2ee_rotate_now',
      'e2ee_verify_person',
      'e2ee_safety_number',
      'e2ee_call_refresh_keys',
      'webhook_copy_url',
      'webhook_rotate',
      'out_webhook_new_secret',
      'join_server',
      'server_create_invite',
      'server_copy_invite',
      'channel_invite',
    ]
    expect(sensitive.filter(id => !actionById(id)?.secret)).toEqual([])
  } finally {
    remove()
    effects.dispose()
  }
})
