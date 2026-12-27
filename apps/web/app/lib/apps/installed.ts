// A definition describes the workspace. Permission decisions and field masks
// belong to the instance, including after an administrator changes a role.
export interface Field {
  name: string
  label?: string
  type: string
  required?: boolean
  min?: number
  max?: number
  default?: unknown
  choices?: string[]
  multiple?: boolean
  ref?: string | string[]
  doc?: { kind: string; max_kib?: number }
  of?: Field
  fields?: Field[]
}

export interface Keep {
  keep: 'all' | 'newest' | 'for' | 'until_done'
  n?: number
  days?: number
  hours?: number
  field?: string
  after_days?: number
}
export interface WorkspaceAction {
  name: string
  label: string
  scope: 'app' | 'record'
  collection?: string
  args: Field[]
  rule: string
  authority: 'invoker'
  reads?: 'member'
  code: { lang: 'wasm'; src: string; export?: string }
  fuel?: number
  confirm?: boolean
  creates?: string[]
  mutate?: ('update' | 'delete')[]
  on?: ('create' | 'update')[]
}
export interface AppLinkContract {
  name: string
  sends: { collection: string; fields: string[] }[]
  accepts: { collection: string; fields: string[]; into: string }[]
}
export interface Collection {
  name: string
  label?: string
  title?: string
  fields: Field[]
  see: string
  create: string
  delete: string
  update: { fields: string[] | '*'; rule: string; message?: string }[]
  see_fields?: { fields: string[] | '*'; rule: string }[]
  search?: string[]
  thread?: { reply: string }
  prune?: Keep
  limits?: { records?: number; record_kib?: number; text_mib?: number }
  emits?: { on: ('create' | 'update')[]; action?: string; link?: string }[]
  indexes?: { name: string; keys: string[]; unique?: boolean }[]
}

export interface AppDefinition {
  format: 1
  id: string
  name: string
  description?: string
  author: { name: string }
  version: string
  collections: Collection[]
  roles?: { name: string; label: string; bind?: 'owner' | 'admins' | 'everyone' | 'none' }[]
  signals?: { name: string; fields: Field[]; send: string; receive: string }[]
  actions?: WorkspaceAction[]
  limits?: Collection['limits']
  links?: AppLinkContract[]
  requires?: {
    plugin?: { id: string; version: string; reason: string; repo?: string; optional?: boolean }
  }
  privileges?: { name: string; label?: string }[]
  pages: {
    route: string
    title: string
    view: { c: string; collection?: string; [key: string]: unknown }
  }[]
}

export interface InstalledApp {
  id: number
  server: string
  dm?: number | null
  definition: AppDefinition
  can_manage: boolean
  revision: number
  state: 'on' | 'paused' | 'removed'
  rollback?: boolean
}

export interface AppRecord {
  id: string
  collection: string
  author: string
  created_at: number
  updated_at: number
  version: number
  values: Record<string, unknown>
}

export type AppWrite =
  | { op: 'create'; collection: string; cid?: string; values: Record<string, unknown> }
  | { op: 'update'; id: string; version: number; values: Record<string, unknown> }
  | { op: 'delete'; id: string; version: number }

export interface AppQuery {
  collection: string
  cursor?: string | null
  q?: string
  limit?: number
}

export interface AppPage {
  records: AppRecord[]
  more: boolean
  cursor: string | null
}

export interface AppClient {
  signal(
    id: number,
    name: string,
    values: Record<string, unknown>,
    signal?: AbortSignal
  ): Promise<unknown>
  query(id: number, query: AppQuery, signal?: AbortSignal): Promise<AppPage>
  write(
    id: number,
    writes: AppWrite[],
    signal?: AbortSignal
  ): Promise<{ records: AppRecord[]; ids: Record<string, string> }>
  docHistory(
    id: number,
    record: string,
    field: string,
    signal?: AbortSignal
  ): Promise<{ n: number; name: string; author: string; created_at: number }[]>
  docVersion(
    id: number,
    record: string,
    field: string,
    n: number,
    signal?: AbortSignal
  ): Promise<{ n: number; value: unknown }>
  docSave(
    id: number,
    record: string,
    field: string,
    version: number,
    name: string,
    signal?: AbortSignal
  ): Promise<unknown>
  docRestore(
    id: number,
    record: string,
    field: string,
    n: number,
    version: number,
    signal?: AbortSignal
  ): Promise<unknown>
  sheetValues(
    id: number,
    record: string,
    field: string,
    signal?: AbortSignal
  ): Promise<{ values: string[][]; version: number }>
  sheetExport(id: number, record: string, field: string, signal?: AbortSignal): Promise<Blob>
  sheetImport(
    id: number,
    record: string,
    field: string,
    version: number,
    file: Blob,
    signal?: AbortSignal
  ): Promise<unknown>
}
