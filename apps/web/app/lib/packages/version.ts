interface Version {
  major: number
  minor: number
  patch: number
  pre: string[]
}

const version =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([\w.-]+))?(?:\+([a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*))?$/

export function packageVersion(text: string): Version | null {
  if (text.length > 128) return null
  const match = version.exec(text)
  if (!match) return null
  const [major, minor, patch] = match.slice(1, 4).map(Number)
  const pre = match[4]?.split('.') ?? []
  if (![major, minor, patch].every(Number.isSafeInteger)) return null
  if (pre.some(id => !id || id.includes('_') || /^0\d+$/.test(id))) return null
  return { major, minor, patch, pre }
}

const release = (a: Version, b: Version) =>
  a.major - b.major || a.minor - b.minor || a.patch - b.patch

export function compareVersion(a: Version, b: Version): number {
  const order = release(a, b)
  if (order) return Math.sign(order)
  if (!a.pre.length || !b.pre.length) return Math.sign(b.pre.length - a.pre.length)
  for (let i = 0; i < Math.min(a.pre.length, b.pre.length); i++) {
    const left = a.pre[i]
    const right = b.pre[i]
    if (left === right) continue
    const l = /^\d+$/.test(left)
    const r = /^\d+$/.test(right)
    if (l !== r) return l ? -1 : 1
    if (l && left.length !== right.length) return Math.sign(left.length - right.length)
    return left < right ? -1 : 1
  }
  return Math.sign(a.pre.length - b.pre.length)
}

export function satisfiesVersion(text: string, range: string): boolean {
  const v = packageVersion(text)
  if (!v || range.length > 256) return false
  let admits = !v.pre.length
  for (const part of range.split(',')) {
    const bound = /^(\^|~|>=|<=|>|<|=)?\s*(\S+)$/.exec(part.trim())
    if (!bound) return false
    const base = packageVersion(bound[2])
    if (!base) return false
    if (base.pre.length && !release(v, base)) admits = true
    const order = compareVersion(v, base)
    switch (bound[1]) {
      case '^':
        if (order < 0 || v.major !== base.major) return false
        if (!base.major && (v.minor !== base.minor || (!base.minor && v.patch !== base.patch)))
          return false
        break
      case '~':
        if (order < 0 || v.major !== base.major || v.minor !== base.minor) return false
        break
      case '>=':
        if (order < 0) return false
        break
      case '<=':
        if (order > 0) return false
        break
      case '>':
        if (order <= 0) return false
        break
      case '<':
        if (order >= 0) return false
        break
      default:
        if (order !== 0) return false
    }
  }
  return admits
}

// An app can name a stable major or minor line. Keep these app-only
// shorthands out of plugin dependency ranges.
export function matchesAppRequirement(text: string, range: string) {
  if (range.length > 256) return false
  const family = /^(0|[1-9]\d*)(?:\.(0|[1-9]\d*))?\.x$/.exec(range.trim())
  if (!family) return satisfiesVersion(text, range)
  const version = packageVersion(text)
  return (
    !!version &&
    !version.pre.length &&
    String(version.major) === family[1] &&
    (family[2] === undefined || String(version.minor) === family[2])
  )
}
