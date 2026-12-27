// A local explanation for the choices in the builder. The instance checks
// operations against the real member and record, independently of this preview.
export interface TestMember {
  author: boolean
  owner: boolean
  admin: boolean
  roles: string[]
  privileges?: string[]
  link?: string
}

export const ruleChoices = [
  ['true', 'Everyone in the place'],
  ['author == me', 'The record’s author'],
  ['me.owner', 'The owner'],
  ['me.admin', 'Admins'],
  ['false', 'Nobody'],
] as const

export function testRule(source: string, member?: TestMember): boolean | undefined {
  if (!source || source.length > 2048) return undefined
  const tokens =
    /\s*(me\.role\(\s*"([a-zA-Z][a-zA-Z0-9_]{0,39})"\s*\)|author\s*(==|!=)\s*me|me\.can\(\s*"([a-z][a-z0-9_]{0,39})"\s*(?:,\s*(?:record\.)?id\s*)?\)|me\.link\(\s*"([a-z][a-z0-9_]{0,39})"\s*\)|me\.member|me\.owner|me\.admin|true|false|&&|\|\||[!()])/y
  const input = source.trim()
  let position = 0
  let count = 0
  let grants = 0
  function next() {
    if (++count > 256) throw new RangeError()
    tokens.lastIndex = position
    const token = tokens.exec(input)
    if (token) position = tokens.lastIndex
    return token
  }
  let token = next()
  const take = (op: string) => {
    if (token?.[1] !== op) return false
    token = next()
    return true
  }
  function term(depth: number): boolean {
    if (depth >= 16) throw new RangeError()
    if (take('!')) {
      // The server binds ! before ==. An author comparison needs parentheses.
      if (token?.[3]) throw new SyntaxError()
      return !term(depth + 1)
    }
    if (take('(')) {
      const result = or(depth + 1)
      if (!take(')')) throw new SyntaxError()
      return result
    }
    if (take('true')) return true
    if (take('false')) return false
    if (take('me.member')) return !member?.link
    if (take('me.owner')) return !!member?.owner
    if (take('me.admin')) return !!member?.admin
    const role = token?.[2]
    const comparison = token?.[3]
    const privilege = token?.[4]
    const link = token?.[5]
    token = next()
    if (link) return member?.link === link
    if (role) return !!member?.roles.includes(role)
    if (privilege) {
      if (++grants > 8) throw new RangeError()
      return !!member?.privileges?.includes(privilege)
    }
    if (comparison) return !!member?.author === (comparison === '==')
    throw new SyntaxError()
  }
  function and(depth: number) {
    let value = term(depth)
    while (take('&&')) value = term(depth) && value
    return value
  }
  function or(depth: number) {
    let value = and(depth)
    while (take('||')) value = and(depth) || value
    return value
  }
  try {
    const value = or(0)
    return token || position !== input.length ? undefined : value
  } catch {
    return undefined
  }
}
