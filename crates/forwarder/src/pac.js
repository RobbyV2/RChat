// PAC helpers never ask the OS about a destination or expose its interfaces.
;(() => {
  function dnsResolve() {
    return null
  }
  function isResolvable() {
    return false
  }
  function myIpAddress() {
    return '127.0.0.1'
  }
  function alert() {}
  function isPlainHostName(host) {
    return !host.includes('.') && !host.includes(':')
  }
  function dnsDomainIs(host, suffix) {
    return host.endsWith(suffix)
  }
  function dnsDomainLevels(host) {
    return host.split('.').length - 1
  }
  function localHostOrDomainIs(host, name) {
    return host === name || (isPlainHostName(host) && name.startsWith(host + '.'))
  }
  function shExpMatch(value, pattern) {
    let i = 0,
      j = 0,
      star = -1,
      last = 0
    while (i < value.length) {
      if (pattern[j] === '*') {
        star = j++
        last = i
      } else if (pattern[j] === '?' || pattern[j] === value[i]) {
        ++i
        ++j
      } else if (star >= 0) {
        j = star + 1
        i = ++last
      } else return false
    }
    while (pattern[j] === '*') ++j
    return j === pattern.length
  }
  function isInNet(host, network, mask) {
    function ip(value) {
      const parts = value.split('.')
      if (parts.length !== 4 || !parts.every(p => /^[0-9]{1,3}$/.test(p) && +p < 256)) return null
      return parts.reduce((v, p) => (v << 8) | +p, 0)
    }
    const h = ip(host),
      n = ip(network),
      m = ip(mask)
    return h !== null && n !== null && m !== null && (h & m) === (n & m)
  }
  function pacNow(args) {
    const now = new Date()
    const utc = args[args.length - 1] === 'GMT'
    if (utc) args.pop()
    return key => now[(utc ? 'getUTC' : 'get') + key]()
  }
  function pacBetween(value, start, end = start) {
    if (start < 0 || end < 0) return false
    return start <= end ? value >= start && value <= end : value >= start || value <= end
  }
  function weekdayRange(...args) {
    const now = pacNow(args)
    const days = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT']
    return pacBetween(now('Day'), ...args.map(day => days.indexOf(day)))
  }
  function timeRange(...args) {
    const now = pacNow(args)
    const h = now('Hours'),
      m = now('Minutes'),
      s = now('Seconds')
    const [a, b, c, d, e, f] = args
    if (args.length <= 2) return pacBetween(h, a, b)
    if (args.length === 4) return pacBetween(h * 60 + m, a * 60 + b, c * 60 + d)
    return (
      args.length === 6 &&
      pacBetween(h * 3600 + m * 60 + s, a * 3600 + b * 60 + c, d * 3600 + e * 60 + f)
    )
  }
  function dateRange(...args) {
    const now = pacNow(args)
    const months = [
      'JAN',
      'FEB',
      'MAR',
      'APR',
      'MAY',
      'JUN',
      'JUL',
      'AUG',
      'SEP',
      'OCT',
      'NOV',
      'DEC',
    ]
    const month = value => months.indexOf(value)
    const day = now('Date'),
      m = now('Month'),
      y = now('FullYear')
    const [a, b, c, d, e, f] = args
    if (args.length <= 2) {
      if (typeof a === 'string') return pacBetween(m, month(a), month(b || a))
      return pacBetween(a > 31 ? y : day, a, b)
    }
    if (args.length === 4) {
      if (typeof a === 'string') return pacBetween(y * 12 + m, b * 12 + month(a), d * 12 + month(c))
      return pacBetween(m * 32 + day, month(b) * 32 + a, month(d) * 32 + c)
    }
    return (
      args.length === 6 &&
      pacBetween(
        (y * 12 + m) * 32 + day,
        (c * 12 + month(b)) * 32 + a,
        (f * 12 + month(e)) * 32 + d
      )
    )
  }

  // Only the public PAC names belong in the script's global scope.
  Object.assign(globalThis, {
    dnsResolve,
    isResolvable,
    myIpAddress,
    alert,
    isPlainHostName,
    dnsDomainIs,
    dnsDomainLevels,
    localHostOrDomainIs,
    shExpMatch,
    isInNet,
    weekdayRange,
    timeRange,
    dateRange,
  })
})()
