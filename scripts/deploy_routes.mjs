import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import table from '../deploy/routes.json' with { type: 'json' }

export function routesForDeploy(table, nginx) {
  const expanded = table.flatMap(row =>
    row.path.startsWith('/api/')
      ? [row, { ...row, path: row.path.replace('/api/', '/api/v1/') }]
      : [row]
  )

  const locations = expanded.flatMap(({ path, match, role, zone, exactZone, socket }) => {
    const block = (pattern, limit) => {
      const lines = [`        location ${pattern} {`]
      if (role === 'deny') lines.push('            return 404;')
      else {
        if (role === 'peerjs') lines.push('            limit_conn peers 50;')
        if (limit)
          lines.push(
            `            limit_req zone=${limit} burst=${role === 'peerjs' ? 50 : 30} nodelay;`
          )
        lines.push(`            proxy_pass http://${role};`)
        if (socket)
          lines.push('            proxy_read_timeout 1h;', '            proxy_send_timeout 1h;')
      }
      return [...lines, '        }'].join('\n')
    }
    if (match === 'Regex') return [block(`~ ^${path}$`, zone)]
    if (match === 'Exact') return [block(`= ${path}`, zone)]
    if (path === '/' || role === 'peerjs') return [block(path, zone)]
    const plain = path === '/api' ? '' : '^~ '
    return [block(`= ${path}`, exactZone ?? zone), block(`${plain}${path}/`, zone)]
  })

  // Keep the front matter that operators edit and replace only the public locations.
  const marker = '        # Routes from deploy/routes.json'
  const before = nginx.indexOf(marker)
  if (before < 0) throw new Error('Missing nginx route marker')
  const conf = `${nginx.slice(0, before)}${marker}\n${locations.join('\n\n')}\n    }\n}\n`

  // Extended regexp matches only select a limit. The portable routes already cover them.
  const routes = expanded.filter(r => r.match !== 'Regex')
  const paths = routes.map(({ path, match, role }) =>
    [
      `          - path: ${path}`,
      `            pathType: ${match}`,
      '            backend:',
      '              service:',
      `                name: rchat-${role}`,
      `                port: { number: ${role === 'peerjs' ? 9001 : 3000} }`,
    ].join('\n')
  )
  const groups = new Map()
  for (const route of routes) {
    const key = [route.role, route.socket].join('/')
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key).push(route)
  }
  const rules = []
  for (const group of groups.values()) {
    const { socket, role } = group[0]
    for (let i = 0; i < group.length; i += 8) {
      const lines = ['    - matches:']
      for (const { match, path } of group.slice(i, i + 8))
        lines.push(
          '        - path:',
          `            type: ${match === 'Exact' ? 'Exact' : 'PathPrefix'}`,
          `            value: ${path}`
        )
      if (socket) lines.push('      timeouts: { request: 0s }')
      lines.push(
        '      backendRefs:',
        `        - name: rchat-${role}`,
        `          port: ${role === 'peerjs' ? 9001 : 3000}`
      )
      rules.push(lines.join('\n'))
    }
  }
  const header = '# Routes from deploy/routes.json. Edit a copy for your site.'
  const edge = [
    '    nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"',
    '    nginx.ingress.kubernetes.io/proxy-send-timeout: "3600"',
    '    nginx.ingress.kubernetes.io/proxy-body-size: 26m',
  ]
  // ingress-nginx counts a limit per Ingress, so each zone gets its own.
  const zones = new Map()
  for (const { path, match, role, zone, exactZone } of expanded) {
    const add = (name, pattern) => {
      if (!name || role === 'peerjs') return
      if (!zones.has(name)) zones.set(name, [])
      zones.get(name).push({ pattern, role })
    }
    if (match === 'Prefix') {
      add(exactZone ?? zone, `${path}$`)
      add(zone, `${path}/`)
    } else add(zone, `${path}$`)
  }
  const limited = [...zones].map(([zone, rows]) =>
    [
      '---',
      'apiVersion: networking.k8s.io/v1',
      'kind: Ingress',
      'metadata:',
      `  name: rchat-${zone}`,
      '  annotations:',
      '    nginx.ingress.kubernetes.io/use-regex: "true"',
      '    nginx.ingress.kubernetes.io/limit-rps: "2"',
      '    nginx.ingress.kubernetes.io/limit-burst-multiplier: "15"',
      ...edge,
      'spec:',
      '  ingressClassName: nginx',
      '  rules:',
      '    - host: chat.example.com',
      '      http:',
      '        paths:',
      ...rows.flatMap(({ pattern, role }) => [
        `          - path: ${pattern}`,
        '            pathType: ImplementationSpecific',
        '            backend:',
        '              service:',
        `                name: rchat-${role}`,
        '                port: { number: 3000 }',
      ]),
    ].join('\n')
  )
  return {
    'nginx.conf': conf,
    'helm/rchat/routes.json': JSON.stringify(routes, null, 2) + '\n',
    'k8s/ingress.yaml': `${header}
# For ingress-nginx. The rchat-<zone> Ingresses limit each client address to 2 requests a second
# (burst 30) across all copies; ingress-nginx answers 503 past it unless its ConfigMap sets
# limit-req-status-code: "429". Another controller: set its class, drop these annotations and
# set the same timeouts, request size and limits there.
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: rchat
  annotations:
${edge.join('\n')}
spec:
  ingressClassName: nginx
  rules:
    - host: chat.example.com
      http:
        paths:
${paths.join('\n')}
${limited.join('\n')}
`,
    'k8s/httproute.yaml': `${header}
apiVersion: gateway.networking.k8s.io/v1
kind: HTTPRoute
metadata:
  name: rchat
spec:
  parentRefs:
    - name: public
  hostnames: [chat.example.com]
  rules:
${rules.join('\n')}
`,
  }
}

if (import.meta.main) {
  const dir = join(import.meta.dir, '..', 'deploy')
  const nginx = readFileSync(join(dir, 'nginx.conf'), 'utf8')
  for (const [path, contents] of Object.entries(routesForDeploy(table, nginx)))
    writeFileSync(join(dir, path), contents)
}
