'use client'
import type { Local } from '../lib/p2p/limits'
import { passProblem, passStrength, SLOW_KDF } from '../lib/p2p/transfer'
import { FieldError } from './ui'
import { TextField } from './controls'

// A new passphrase typed twice, with how strong it looks and what is wrong with it: for every
// file sealed under a passphrase.

export interface PassPair {
  pass: string
  again: string
}

type Limits = Pick<Local['transfer'], 'passMin'>

const strengthCls = ['text-error', 'text-error', 'text-tertiary', 'text-primary']

// Null when `value` can seal a file.
export const passPairProblem = (value: PassPair, limits: Limits) =>
  passProblem(value.pass, value.again, limits)

export function PassphrasePair({
  value,
  onChange,
  limits,
}: {
  value: PassPair
  onChange: (v: PassPair) => void
  limits: Limits
}) {
  const strength = passStrength(value.pass, limits)
  const problem = value.again ? passProblem(value.pass, value.again, limits) : null
  return (
    <>
      <TextField
        type="password"
        autoComplete="new-password"
        value={value.pass}
        onChange={e => onChange({ ...value, pass: e.target.value })}
        placeholder={`Passphrase (at least ${limits.passMin} characters)`}
        label="Passphrase"
        labelShown={false}
      />
      <TextField
        type="password"
        autoComplete="new-password"
        value={value.again}
        onChange={e => onChange({ ...value, again: e.target.value })}
        placeholder="Passphrase again"
        label="Passphrase again"
        labelShown={false}
      />
      {value.pass && (
        <p data-strength={strength.score} className={`text-xs ${strengthCls[strength.score]}`}>
          {strength.label}
        </p>
      )}
      <FieldError message={problem} />
    </>
  )
}

// Next to the progress of a key made in JavaScript, once it has run for `SLOW_AFTER` ms.
export const SlowNote = () => (
  <p role="status" data-slow-kdf className="text-xs text-on-surface">
    {SLOW_KDF}
  </p>
)
