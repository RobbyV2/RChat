import type { Addr } from './types'
import { displayQualified, hostOf, isHost, normalizeHost } from '../qualified'

export interface AddressChip {
  value: Addr
  name: string
  host: string | null
  p2p: boolean
  valid: boolean
  error: string | null
}

const p2p = /^p2p:[A-Za-z0-9_-]{1,64}$/
const name = /^[a-z0-9_.-]{1,100}$/

// Identity keys and per-letter blinds are case-sensitive base64url.
export const addressKey = (value: string) =>
  value.startsWith('p2p:') || value.startsWith('blind:') ? value : value.toLowerCase()

export const letterHost = (home: string) => hostOf(home) ?? normalizeHost(home)

export const normalizeAddress = (raw: string, home: string): Addr => {
  const value = raw.trim()
  if (value.startsWith('p2p:')) return value
  const at = value.lastIndexOf('@')
  if (at > 0) return `${value.slice(0, at).toLowerCase()}@${value.slice(at + 1).toLowerCase()}`
  return `${value.toLowerCase()}@${letterHost(home)}`
}

export const parseAddress = (raw: string, home: string): AddressChip => {
  const value = normalizeAddress(raw.replace(/^@/, ''), home)
  if (p2p.test(value))
    return { value, name: value.slice(4), host: null, p2p: true, valid: true, error: null }
  const at = value.lastIndexOf('@')
  const user = at > 0 ? value.slice(0, at) : ''
  const hostPart = at > 0 ? value.slice(at + 1) : ''
  const valid = name.test(user) && isHost(hostPart)
  return {
    value,
    name: user,
    host: hostPart || null,
    p2p: false,
    valid,
    error: valid ? null : 'Enter a name, name@instance, or P2P contact.',
  }
}

export const addressTokens = (raw: string) => raw.split(/[\s,;]+/u).filter(Boolean)

export const parseAddressList = (raw: string, home: string): AddressChip[] => {
  const seen = new Set<string>()
  const out: AddressChip[] = []
  for (const token of addressTokens(raw)) {
    const chip = parseAddress(token, home)
    if (seen.has(chip.value)) continue
    seen.add(chip.value)
    out.push(chip)
  }
  return out
}

// The hosted endpoint routes every qualified address to federation, even a local host.
// Keep full origins for storage keys and strip the local host only at the address boundary.
export const hostedAddresses = (text: string, home: string) => {
  const host = letterHost(home)
  const chips = parseAddressList(text, host)
  const error = chips.some(chip => !chip.valid)
    ? 'Enter a username or name@instance. Separate recipients with commas.'
    : chips.some(chip => chip.p2p)
      ? 'Choose a P2P identity in Letters to write to a peer contact.'
      : null
  return {
    values: [...new Set(chips.map(chip => displayQualified(chip.value, host)))],
    error,
  }
}
