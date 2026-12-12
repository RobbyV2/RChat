import { bool, obj, str, type Infer } from './schema'

export const MAX_PROGRAMS = 32
export const MAX_PROGRAM_NAME = 96
const name = str({ min: 1, max: MAX_PROGRAM_NAME })
  .refine(
    text =>
      text.trim() === text &&
      text !== '.' &&
      text !== '..' &&
      /^[\p{Alphabetic}\p{N} ._+()[\]-]+$/u.test(text),
    'an executable name'
  )
  .brand<'ProgramName'>()

export type ProgramName = Infer<typeof name>

const names = (max: number) =>
  name.array({ max }).refine(
    all => new Set(all.map(n => n.toLowerCase())).size === all.length,
    'different programs'
  )

export const captureSelection = obj({
  selected: names(MAX_PROGRAMS).refine(all => all.length > 0, 'one or more programs'),
  families: obj({ name, aliases: names(32) }).array({ max: 16 }),
})

export type CaptureSelection = Infer<typeof captureSelection>
export const runningChoices = obj({ names: names(256), limited: bool }).nullable()
export type RunningChoices = NonNullable<Infer<typeof runningChoices>>

const choiceOf = (text: string, selection: CaptureSelection): ProgramName | null => {
  const parsed = name.parse(text.trim())
  if (!parsed.ok) return null
  const key = parsed.value.toLowerCase()
  const matches = (n: string) => n.toLowerCase() === key
  const alias = selection.families.find(group => matches(group.name) || group.aliases.some(matches))
  return alias?.name ?? selection.selected.find(matches) ?? parsed.value
}

export const programRows = (
  available: readonly ProgramName[],
  selected: readonly ProgramName[],
  search: string
) => {
  const find = search.trim().toLowerCase()
  const chosen = new Set(selected.map(n => n.toLowerCase()))
  return available
    .filter(n => !chosen.has(n.toLowerCase()) && n.toLowerCase().includes(find))
    .sort((a, b) => a.localeCompare(b))
}

// A manual entry, a preset and several picks all commit as one bounded selection.
// Never leave the first part of a rejected batch in the draft.
export function addPrograms(
  selection: CaptureSelection,
  selected: readonly ProgramName[],
  additions: readonly string[]
): { error: string } | { selected: ProgramName[] } {
  const next = [...selected]
  const keys = new Set(selected.map(name => name.toLowerCase()))
  for (const text of additions) {
    const program = choiceOf(text, selection)
    if (!program) return { error: 'Enter the executable name without its folder.' }
    const key = program.toLowerCase()
    if (keys.has(key)) return { error: 'That program is already selected.' }
    if (next.length >= MAX_PROGRAMS)
      return { error: 'Clear a selection to add another program.' }
    keys.add(key)
    next.push(program)
  }
  return { selected: next }
}

export function programOptions(initial: CaptureSelection, selected: readonly ProgramName[]) {
  return Array.from(new Set([
    ...initial.families.map(family => family.name),
    ...initial.selected,
    ...selected,
  ]))
}
