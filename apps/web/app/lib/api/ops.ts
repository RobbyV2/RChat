// What one API operation takes and answers: its method and path under the versioned base, the
// decoder of its answer (null for an answer that is not JSON) and whether it pages with
// `X-Next-Cursor`. The generated table (`ops` in `gen.ts`) is the only source of these.
import type { Sent } from './watched'
import type { Page } from '../lists'
import type { Schema } from '../schema'

declare const parts: unique symbol

export interface Op<P, Q, B, R, Paged extends boolean> {
  readonly method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'
  readonly path: string
  readonly ok: Schema<R> | null
  readonly paged: Paged
  readonly [parts]?: { path: P; query: Q; body: B }
}

export const op = <P, Q, B, R, Paged extends boolean = false>(o: {
  method: Op<P, Q, B, R, Paged>['method']
  path: string
  ok: Schema<R> | null
  paged: Paged
}): Op<P, Q, B, R, Paged> => o

type Part<K extends string, T> = [T] extends [never]
  ? unknown
  : Record<string, never> extends T
    ? { [k in K]?: T }
    : { [k in K]: T }

// How a call is sent, besides what the operation takes.
export interface CallOptions {
  signal?: AbortSignal
  headers?: Record<string, string>
  keepalive?: boolean
  timeoutMs?: number
  // Hears how the body leaves: how much of it is sent, of how much.
  sent?: Sent
}

// The arguments of a call to `o`: its path parameters, query and body, each only when it has
// them (and optional when every field of it is).
export type ArgsOf<O> =
  O extends Op<infer P, infer Q, infer B, unknown, boolean>
    ? Part<'path', P> & Part<'query', Q> & Part<'body', B> & CallOptions
    : never

// What a call to `o` gives: the decoded answer, a page of it, or the response itself for an
// answer that is not JSON.
export type ResultOf<O> =
  O extends Op<unknown, unknown, unknown, infer R, infer Paged>
    ? Paged extends true
      ? Page<R extends readonly (infer T)[] ? T : never>
      : [R] extends [never]
        ? Response
        : R
    : never
