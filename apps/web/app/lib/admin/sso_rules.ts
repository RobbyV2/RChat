import type { ops } from '../api/gen'
import type { ResultOf } from '../api/ops'

export type SignOnSettings = ResultOf<typeof ops.admin_sso_rules>
export type GroupRule = SignOnSettings['group_profiles'][number]

export function moveRule<T>(rules: T[], index: number, step: -1 | 1) {
  const next = index + step
  if (index < 0 || index >= rules.length || next < 0 || next >= rules.length) return rules
  const moved = rules.slice()
  moved.splice(next, 0, ...moved.splice(index, 1))
  return moved
}

// A file key wins over a name. Preserve unresolved values so an archived
// profile can never make the browser silently select the first live option.
export function profileChoice(profiles: SignOnSettings['profiles'], reference: string) {
  const key = reference.trim()
  return (
    profiles.find(p => p.key === key) ??
    profiles.find(p => p.name.toLowerCase() === key.toLowerCase())
  )
}

// "refuse" is a normal key in a group rule, but is reserved for the
// unmatched action. Use the name there only if it resolves to this profile.
export function unmatchedChoices(profiles: SignOnSettings['profiles']) {
  return profiles.flatMap(p => {
    if (p.key !== 'refuse') return [p]
    const key = [p.name, p.name.toUpperCase()].find(
      ref => ref !== 'refuse' && profileChoice(profiles, ref) === p
    )
    return key ? [{ ...p, key }] : []
  })
}

export function signOnChanges(
  saved: SignOnSettings,
  rules: GroupRule[],
  unmatched: string,
  groupsLocked: boolean,
  unmatchedLocked: boolean
) {
  const changed =
    rules.length !== saved.group_profiles.length ||
    rules.some(
      (rule, i) =>
        rule.group !== saved.group_profiles[i].group ||
        rule.profile !== saved.group_profiles[i].profile
    )
  const groups = !groupsLocked && changed
  const fallback = !unmatchedLocked && unmatched !== saved.unmatched
  const invalid =
    (groups && rules.some(r => !r.group.trim() || !profileChoice(saved.profiles, r.profile))) ||
    (fallback && unmatched !== 'refuse' && !profileChoice(saved.profiles, unmatched))
  return {
    invalid,
    dirty: groups || fallback,
    body: {
      ...(groups
        ? { group_profiles: rules.map(({ group, profile }) => ({ group, profile })) }
        : {}),
      ...(fallback ? { unmatched } : {}),
    },
  }
}
