import { exempt, routes } from '../../../../../assets/trust_classes.json'

// Use the server's route templates. A parameter takes exactly one non-empty path segment.
const route = (row: string) => {
  const [method, path] = row.split(' ')
  const parts = path.split('/').map(part => (/^\{[^}]+\}$/.test(part) ? null : part))
  return {
    method,
    matches: (given: string[]) =>
      given.length === parts.length &&
      parts.every((part, i) => (part === null ? given[i] !== '' : given[i] === part)),
  }
}

const segments = (path: string) => path.split('?', 1)[0].split('/')

export const SIGNIN_ROUTES = [...routes.signin, ...routes.signin_all].map(route)
export const EXEMPT_ROUTES = Object.values(exempt).flat().map(route)

export const isSigninRoute = (path: string): boolean => {
  const parts = segments(path)
  return SIGNIN_ROUTES.some(r => r.matches(parts))
}

export const isExemptRoute = (method: string, path: string): boolean => {
  const verb = method.toUpperCase()
  const parts = segments(path)
  return EXEMPT_ROUTES.some(r => r.method === verb && r.matches(parts))
}

// The username a sign-in body names, as the server reads it.
export const bodyUsername = (body: unknown): string | undefined => {
  if (typeof body !== 'object' || body === null || body instanceof Blob) return undefined
  if (typeof FormData !== 'undefined' && body instanceof FormData) return undefined
  const name = (body as { username?: unknown }).username
  return typeof name === 'string' ? name : undefined
}
