import { describe, expect, test } from 'bun:test'
import { classifyChange, type Change, type PointLock } from '../plugins/lock'
import vectors from '../../../../../crates/server-api/vectors/lock.json'

describe('structural hook changes shared by client and server plugins', () => {
  for (const group of vectors.groups) {
    const base = group.base as PointLock
    for (const row of group.cases) {
      test(row.name, () => {
        expect(classifyChange(base, row.next as PointLock)).toBe(row.want as Change)
      })
    }
  }
})
