export const eventId = (id: string) =>
  /^[1-9]\d{0,15}$/.test(id) && Number.isSafeInteger(Number(id))

// A channel link can select an event. The fragment never identifies the account
// or grants access to a server, a channel or an event.
export function parseEventFragment(hash: string): string | null {
  const id = hash.slice('#event='.length)
  return hash.startsWith('#event=') && eventId(id) ? id : null
}
