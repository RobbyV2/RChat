// A service's verified URL is the identity of a metadata client. Display
// the canonical host, including a non-default port, even for an IDN.
export function serviceHost(id: string) {
  if (!id.startsWith('https://')) return null
  try {
    const url = new URL(id)
    if (url.username || url.password || url.hash || url.pathname === '/') return null
    return url.host
  } catch {
    return null
  }
}
