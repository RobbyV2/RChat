import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { GuideEditor } from '../../components/onboarding_join/editor'
import { Welcome } from '../../components/onboarding_join/welcome'

test('the guide editor offers visible channels, limits and a locked read-only view', () => {
  for (const peer of [false, true]) {
    const at = {
      textChannels: () => [{ id: '1', name: 'general' }],
      wireId: (id: string) => (peer ? id : Number(id)),
    }
    const config = {
      default_channels: [at.wireId('1')],
      welcome: {
        recommended: [{ channel: at.wireId('1'), text: 'News' }],
        todos: Array.from({ length: 5 }, (_, i) => ({
          id: 't' + i,
          kind: 'post_in' as const,
          text: 'Say hi',
          channel: at.wireId('1'),
        })),
      },
    }
    const render = (disabled: boolean) =>
      renderToStaticMarkup(
        <GuideEditor at={at} config={config} disabled={disabled} change={() => {}} />
      )
    const html = render(false)
    for (const word of [
      'Default channels (1)',
      'Server description',
      'Welcome message',
      'News',
      '#general',
      'Say hi',
      'Add task',
    ])
      expect(html).toContain(word)
    expect(html.match(/<button[^>]* disabled=/g)).toHaveLength(1)
    expect(render(true).match(/<button[^>]* disabled=/g)).toHaveLength(8)
    // A zero flex basis fits every field on one line even when the choices become unreadable.
    const pairs = html.match(
      /<(?:select|input)[^>]+aria-label="(?:Channel|Recommendation|Task)"[^>]*>/g
    )
    expect(pairs).toHaveLength(2 * (1 + config.welcome.todos.length))
    for (const field of pairs ?? []) expect(field).toContain('basis-48')
    expect(html.indexOf('aria-label="Recommendation"')).toBeLessThan(
      html.indexOf('aria-label="Remove recommendation"')
    )
  }
})

test('an unnamed guide task explains what to do and skips channels out of view', () => {
  const html = renderToStaticMarkup(
    <Welcome
      at={{
        textChannels: () => [{ id: '1', name: 'general' }],
        guide: { open: () => {}, update: async () => {} },
      }}
      data={{
        me: { state: 'in', missing: [], rulesDue: null, rulesVersion: null, answers: {} },
        progress: { mode: 'all', picked: [], todos: ['gone'], welcomeDue: false },
        config: {
          welcome: {
            recommended: [{ channel: 1, text: 'Start here' }],
            todos: [
              { id: 'read', kind: 'read_channel', channel: 1 },
              { id: 'send', kind: 'post_in', channel: 1 },
              { id: 'roles', kind: 'pick_roles' },
              { id: 'manual', kind: 'custom' },
              { id: 'gone', kind: 'read_channel', channel: 2, text: 'Removed channel' },
            ],
          },
        },
      }}
      open={() => {}}
      onClose={() => {}}
    />
  )
  for (const label of ['Read #general', 'Send a message in #general', 'Pick roles', 'Mark as done'])
    expect(html).toContain(label)
  expect(html).toContain('general - Start here')
  expect(html).not.toContain('Removed channel')
})
