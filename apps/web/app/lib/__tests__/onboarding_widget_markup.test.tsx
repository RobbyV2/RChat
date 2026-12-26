import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InlineJoin } from '../../widget/quick_join'
import type { OnboardingConfig } from '../automation_source'
import type { P2pApp } from '../p2p/app/runtime'
import { joinAnswers, toggleAnswer, visibleSteps } from '../onboarding_steps'
import { clearAnswers, pendingAnswers, rememberAnswers } from '../widget_join'

const question = {
  id: 'why',
  title: 'Which subjects?',
  kind: 'multiple' as const,
  required: true,
  options: [
    { id: 'one', label: 'Art' },
    { id: 'two', label: 'Music' },
  ],
}
const config: OnboardingConfig = {
  enabled: true,
  rules: { version: 3, items: [{ id: 'r1', text: 'Be kind' }] },
  questions: [question, { id: 'later', when: 'after', title: 'After joining' }],
}

test('hosted and P2P chat frames show only the pre-join steps inline', () => {
  for (const peer of [false, true]) {
    const html = renderToStaticMarkup(
      <InlineJoin config={config} name="Club" peer={peer} cancel={() => {}} join={async () => {}} />
    )
    for (const word of [
      'Be kind',
      'Which subjects?',
      'Art',
      'Music',
      peer ? 'Finish joining in the app' : 'Join server',
    ])
      expect(html).toContain(word)
    expect(html).not.toContain('After joining')
    expect(html).toContain('disabled=""')
  }
})

test('before joining, require agreement, accept only current choices and drop empty answers', () => {
  const art = toggleAnswer({}, question, 'one')
  const both = toggleAnswer(art, question, 'two')
  expect(toggleAnswer(art, question, 'one')).toEqual({})
  expect(toggleAnswer(art, { ...question, kind: 'single' }, 'two')).toEqual({ why: ['two'] })
  expect(joinAnswers(config, false, both)).toBeNull()
  expect(joinAnswers(config, true, { why: ['gone'] })).toBeNull()
  expect(joinAnswers(config, true, { ...both, later: ['extra'] })).toEqual({
    rules_version: 3,
    answers: both,
  })
  expect(joinAnswers({}, false, both)).toEqual({ rules_version: null, answers: {} })
})

test('the app confirms an answer draft only for the chosen identity, room and signed steps', () => {
  const person = {} as P2pApp
  const answers = joinAnswers(config, true, { why: ['one'] })!
  const setup = { room: 'abc', ...visibleSteps(config) }
  rememberAnswers(person, 'abc', { setup, answers })
  expect(pendingAnswers(person, 'abc', config)).toEqual(answers)
  expect(pendingAnswers({} as P2pApp, 'abc', config)).toBeNull()
  expect(pendingAnswers(person, 'def', config)).toBeNull()
  expect(pendingAnswers(person, 'abc', { ...config, rules: { version: 4 } })).toBeNull()
  clearAnswers(person, 'abc')
  expect(pendingAnswers(person, 'abc', config)).toBeNull()
})

const form: OnboardingConfig = {
  requirements: { approval: true },
  application: [
    { id: 'goal', text: 'Why join?', required: true, max: 5 },
    { id: 'more', text: 'Anything else?', required: false, max: 12 },
  ],
}

test('the application asks only current questions and counts whole Unicode characters', () => {
  expect(joinAnswers(form, false, {}, { goal: '  ' })).toBeNull()
  expect(joinAnswers(form, false, {}, { goal: '123456' })).toBeNull()
  expect(
    joinAnswers(form, false, {}, { goal: '  🍐🍐🍐🍐🍐  ', more: ' ', removed: 'omit' })
  ).toEqual({
    rules_version: null,
    answers: {},
    application: { goal: '🍐🍐🍐🍐🍐' },
  })
  expect(joinAnswers(form, false, {}, { goal: 'art', more: 'cards' })?.application).toEqual({
    goal: 'art',
    more: 'cards',
  })
  expect(joinAnswers({ application: [form.application![1]] }, false, {})?.application).toEqual({})
  expect(joinAnswers({}, false, {}, { removed: 'omit' })).not.toHaveProperty('application')
})

test('quick join shows written questions, who sees the answers and the character limits', () => {
  const html = renderToStaticMarkup(
    <InlineJoin config={form} name="Club" peer={false} cancel={() => {}} join={async () => {}} />
  )
  for (const word of [
    'Why join?',
    'Anything else?',
    '(required)',
    '(optional)',
    '0 / 5',
    '0 / 12',
    'Server moderators',
  ])
    expect(html).toContain(word)
  expect(html.match(/<textarea/g)).toHaveLength(2)
  expect(html).toContain('disabled=""')
})
