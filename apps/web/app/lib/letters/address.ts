import type { Addr } from './types'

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
const host = /^[a-z0-9.-]{1,253}(?::[0-9]{1,5})?$/

export const normalizeAddress = (raw: string, home: string): Addr => {
  const value = raw.trim()
  if (value.startsWith('p2p:')) return value
  const at = value.lastIndexOf('@')
  if (at > 0) return `${value.slice(0, at).toLowerCase()}@${value.slice(at + 1).toLowerCase()}`
  return `${value.toLowerCase()}@${home.toLowerCase()}`
}

export const parseAddress = (raw: string, home: string): AddressChip => {
  const value = normalizeAddress(raw.replace(/^@/, ''), home)
  if (p2p.test(value))
    return { value, name: value.slice(4), host: null, p2p: true, valid: true, error: null }
  const at = value.lastIndexOf('@')
  const user = at > 0 ? value.slice(0, at) : ''
  const hostPart = at > 0 ? value.slice(at + 1) : ''
  const valid = name.test(user) && host.test(hostPart)
  return {
    value,
    name: user,
    host: hostPart || null,
    p2p: false,
    valid,
    error: valid ? null : 'Enter a name, name@instance, or P2P contact.',
  }
}

export const parseAddressList = (raw: string, home: string): AddressChip[] => {
  const seen = new Set<string>()
  const out: AddressChip[] = []
  for (const token of raw
    .split(/[\s,;]+/u)
    .map(x => x.trim())
    .filter(Boolean)) {
    const chip = parseAddress(token, home)
    if (seen.has(chip.value)) continue
    seen.add(chip.value)
    out.push(chip)
  }
  return out
}
