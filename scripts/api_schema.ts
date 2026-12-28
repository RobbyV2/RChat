// The document shapes and versioned operations shared by the client generators.
export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }
export type Node = { [key: string]: Json }

export const isNode = (x: Json | undefined): x is Node =>
  typeof x === 'object' && x !== null && !Array.isArray(x)
export const nodes = (x: Json | undefined): Node[] => (Array.isArray(x) ? x.filter(isNode) : [])
export const REF = '#/components/schemas/'
export const BASE = '/api/v1'
export const METHODS = ['get', 'post', 'put', 'patch', 'delete']
export const node = (x: Json | undefined): Node => (isNode(x) ? x : {})

export function* endpoints(doc: Json) {
  const paths = node(node(doc).paths)
  for (const [path, item] of Object.entries(paths)) {
    if (!path.startsWith(BASE + '/') || !isNode(item)) continue
    for (const method of METHODS) {
      const operation = item[method]
      if (!isNode(operation) || typeof operation.operationId !== 'string') continue
      yield { path, method, operation, id: operation.operationId }
    }
  }
}

export function success(operation: Node) {
  const responses = node(operation.responses)
  const ok = [responses['200'], responses['201'], responses['202']].find(isNode)
  const content = node(ok?.content)
  const json = node(content['application/json'])
  const paged = Object.keys(node(ok?.headers)).some(h => h.toLowerCase() === 'x-next-cursor')
  return { ok, content, json, paged }
}
