import { describe, expect, test } from 'bun:test'
import { componentsOf, heldState } from '../automation_components'

describe('the components of a post', () => {
  test('rows keep the components that read and drop the rest', () => {
    const rows = componentsOf([
      [
        { type: 'button', cid: 'fans', label: 'Fans', do: 'role', role: 4 },
        { type: 'button', cid: 'go', label: 'Go', do: 'run', style: 'primary' },
        { type: 'button', cid: 'bad', label: 'Bad', do: 'fly' },
      ],
      [{ type: 'select', cid: 'pick', options: [{ value: 'a', label: 'A', role: 'r9' }] }],
      [{ type: 'button' }],
      'nope',
    ])
    expect(rows.map(r => r.map(c => c.cid))).toEqual([['fans', 'go'], ['pick']])
    expect(componentsOf(undefined)).toEqual([])
    expect(componentsOf({ rows: [] })).toEqual([])
  })

  test('the roles held press their buttons and pick their options', () => {
    const rows = componentsOf([
      [
        { type: 'button', cid: 'fans', label: 'Fans', do: 'role', role: 4 },
        { type: 'button', cid: 'mods', label: 'Mods', do: 'role', role: 5 },
      ],
      [
        {
          type: 'select',
          cid: 'pick',
          max: 2,
          options: [
            { value: 'a', label: 'A', role: 'r9' },
            { value: 'b', label: 'B', role: 'r8' },
          ],
        },
      ],
    ])
    const { pressed, picks } = heldState(rows, ['4', 'r8'])
    expect([...pressed]).toEqual(['fans'])
    expect(picks).toEqual({ pick: ['b'] })
  })
})
