// The mark by a person's name that says how far this device trusts their key: P2P contacts by
// their identity key, accounts by their encryption key.
export type TrustMark = 'verified' | 'warning' | 'unverified' | 'changed'

const TEXT: Record<TrustMark, string> = {
  verified: 'Verified',
  warning: 'Identity warning',
  unverified: 'Not verified',
  changed: 'Encryption key changed',
}

export const markText = (m: TrustMark) => TEXT[m]

// An account shows a mark only once verified, or when its verified key changed.
export const accountMark = (
  state: 'unverified' | 'verified' | 'changed' | null
): TrustMark | null => (state === 'verified' || state === 'changed' ? state : null)
