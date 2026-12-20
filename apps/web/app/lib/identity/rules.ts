import { sharedRules, type PermsModule } from '../perms'
import { arr, bool, lit, obj, parseJson, str, union, type Infer, type Schema } from '../schema'

export const strings = arr(str())

export const scope = obj({
  scope: str(),
  line: str(),
  part: union(lit(1), lit(2)),
  group: str(),
  strong: bool,
  required: bool,
  servers: union(lit('none'), lit('pick'), lit('join'), lit('channel'), lit('chats')),
  fromClient: bool,
  stepUp: bool,
})
const requirement = obj({
  key: union(lit('new_password'), lit('totp'), lit('backup_phrase')),
  label: str(),
  step: str(),
})
const catalogShape = obj({
  scopes: arr(scope),
  groups: strings,
  perServer: strings,
  read: strings,
  write: strings,
  requirements: arr(requirement),
})

export const readRule = <T>(text: string | undefined, schema: Schema<T>): T => {
  const value = text !== undefined && parseJson(text, schema)
  if (!value || !value.ok) throw new Error('Invalid account rules')
  return value.value
}

const catalogs = new WeakMap<PermsModule, Infer<typeof catalogShape>>()

export const catalog = () => {
  const rules = sharedRules()
  const have = catalogs.get(rules)
  if (have) return have
  const value = readRule(rules.identity_catalog(), catalogShape)
  catalogs.set(rules, value)
  return value
}
