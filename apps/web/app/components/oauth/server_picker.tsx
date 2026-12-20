import { joinPicks } from '../../lib/identity/authorization'
import { CheckRow, RadioRow, TextField } from '../controls'
import { Stack } from '../layout'
import { Covered } from '../covered'

export type JoinSelection = { named: string[]; only: boolean; text: string }
export function selectedJoins(suggestions: readonly string[], choice: JoinSelection) {
  if (suggestions.length) return choice.named.length ? choice.named : null
  return choice.only ? joinPicks(choice.text) : []
}

export function JoinPicker({
  suggestions,
  choice,
  change,
}: {
  suggestions: readonly string[]
  choice: JoinSelection
  change(choice: JoinSelection): void
}) {
  const { named, only, text } = choice
  return (
    <Stack as="fieldset" gap="xs">
      <legend className="text-sm font-medium">Servers this application may join for you</legend>
      {suggestions.length ? (
        suggestions.map(name => (
          <CheckRow
            key={name}
            label={<Covered what="place">Join {name} for you</Covered>}
            checked={named.includes(name)}
            onChange={on =>
              change({ ...choice, named: on ? [...named, name] : named.filter(n => n !== name) })
            }
          />
        ))
      ) : (
        <>
          <RadioRow
            name="application-join"
            label="Any server you could join"
            checked={!only}
            onChange={() => change({ ...choice, only: false })}
          />
          <RadioRow
            name="application-join"
            label="Only these"
            checked={only}
            onChange={() => change({ ...choice, only: true })}
          />
          {only && (
            <TextField
              label="Up to five server names, separated by commas"
              value={text}
              onChange={e => change({ ...choice, text: e.target.value })}
              autoComplete="off"
              spellCheck={false}
              maxLength={330}
            />
          )}
        </>
      )}
      {selectedJoins(suggestions, choice) === null && (
        <p className="text-sm text-error">
          Choose at least one server or turn off this permission.
        </p>
      )}
    </Stack>
  )
}
