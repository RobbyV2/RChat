import type { LetterRule, LetterRuleAction } from '../api/gen'

export type { LetterRule, LetterRuleAction }

export interface LetterRuleSource {
  read: (signal: AbortSignal) => Promise<LetterRule[]>
  save: (rules: LetterRule[]) => Promise<void>
}

export const MAX_LETTER_RULES = 32
export const MAX_RULE_PATTERN = 200
export const MAX_RULE_LABEL = 64

export const yesOrNo = (field: LetterRule['field']) => field === 'remote' || field === 'has_files'

export const validPattern = (text: string) => {
  const clean = text.trim()
  return (
    !!clean &&
    [...clean].length <= MAX_RULE_PATTERN &&
    ![...clean].some(c => {
      const n = c.codePointAt(0)!
      return n < 32 || (n >= 127 && n <= 159)
    })
  )
}

export const validRule = (rule: LetterRule) =>
  (yesOrNo(rule.field) ? ['yes', 'no'].includes(rule.pattern) : validPattern(rule.pattern)) &&
  (rule.action !== 'label' ||
    (!!rule.label && validPattern(rule.label) && [...rule.label.trim()].length <= MAX_RULE_LABEL))

// Runs on the recipient's device for P2P. Hosted deliveries apply the same ordered
// actions on the account's instance. Neither side reads a request's text to filter it.
export function applyLetterRules(
  rules: readonly LetterRule[],
  message: {
    from: string
    subject: string
    body: string
    to?: readonly string[]
    hasFiles?: boolean
  }
): Set<LetterRuleAction> {
  const actions = new Set<LetterRuleAction>()
  const sender = message.from.toLowerCase()
  const domain = sender.includes('@') ? sender.slice(sender.lastIndexOf('@') + 1) : ''
  let subject: string | undefined
  let body: string | undefined
  for (const rule of rules.slice(0, MAX_LETTER_RULES)) {
    if (!rule.enabled || !validRule(rule)) continue
    const pattern = rule.pattern.trim().toLowerCase()
    const match =
      rule.field === 'sender'
        ? sender === pattern
        : rule.field === 'domain'
          ? domain === pattern
          : rule.field === 'remote'
            ? !!domain === (pattern === 'yes')
            : rule.field === 'has_files'
              ? message.hasFiles === (pattern === 'yes')
              : rule.field === 'to'
                ? message.to?.some(address => {
                    const qualified =
                      domain && !address.includes('@') ? address + '@' + domain : address
                    return qualified.toLowerCase() === pattern
                  })
                : rule.field === 'subject'
                  ? (subject ??= message.subject.toLowerCase()).includes(pattern)
                  : rule.field === 'body' && (body ??= message.body.toLowerCase()).includes(pattern)
    if (!match) continue
    actions.add(rule.action)
    if (rule.stop) break
  }
  return actions
}

export function moveRule(rules: readonly LetterRule[], index: number, offset: -1 | 1) {
  const next = [...rules]
  const to = index + offset
  if (index >= 0 && index < rules.length && to >= 0 && to < rules.length) {
    next[to] = rules[index]
    next[index] = rules[to]
  }
  return next
}
