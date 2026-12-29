import { afterAll, afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ApiConsole } from '../../components/api_console'
import { PaletteHost } from '../../components/palette'
import { PaletteLinks } from '../../components/palette_links'
import { PaletteSettingsSection } from '../../components/palette_settings'
import { useApiDoc } from '../api_console'
import type { PaletteItem } from '../palette'
import { closePalette, usePaletteUi } from '../palette_store'
import { useIndexStatus } from '../palette_sync'
import { parseOpenApi, type Operation } from '../openapi'
import { resetSessionCaches, useStore } from '../store'
import { me } from './fixtures'

// Server rendering reads the store's initial state, so the test state goes there.
const initial = useStore.getInitialState()
const saved = { ...initial }
const setState = (patch: Partial<typeof initial>) => {
  useStore.setState(patch)
  Object.assign(initial, useStore.getState())
}

const paletteInitial = usePaletteUi.getInitialState()
const paletteSaved = { ...paletteInitial }
const setPalette = (patch: Partial<typeof paletteInitial>) => {
  usePaletteUi.setState(patch)
  Object.assign(paletteInitial, usePaletteUi.getState())
}

afterAll(() => {
  Object.assign(initial, saved)
  Object.assign(paletteInitial, paletteSaved)
  resetSessionCaches()
})

const ops = parseOpenApi({
  paths: {
    '/api/messages/{id}': {
      delete: {
        operationId: 'delete_message',
        summary: 'Delete a message',
        description: 'Deletes it.\nFor good.',
        parameters: [
          {
            name: 'id',
            in: 'path',
            required: true,
            description: 'Message id',
            schema: { type: 'integer' },
          },
        ],
      },
    },
    '/api/me': {
      patch: {
        operationId: 'patch_me',
        'x-rchat-scope': { default: { permissions: ['account'] } },
        summary: 'Update me',
        requestBody: {
          content: {
            'application/json': {
              schema: {
                type: 'object',
                properties: {
                  bio: { type: ['string', 'null'] },
                  avatar_kind: { type: 'string', enum: ['identicon', 'color'] },
                },
              },
            },
          },
        },
      },
    },
  },
})
const op = (id: string) => ops.find(o => o.id === id) as Operation

describe('api console markup', () => {
  afterEach(() => setState({ guest: false, me: null, settings: saved.settings }))

  test('a form from the parameters and body, with send and copy as curl', () => {
    setState({
      me: me('alice'),
      guest: false,
      settings: { ...saved.settings, personal_tokens: true },
    })
    const html = renderToStaticMarkup(<ApiConsole op={op('patch_me')} onBack={() => {}} />)
    expect(html).toContain('PATCH')
    expect(html).toContain('/api/me')
    expect(html).toContain('>bio<')
    expect(html).toContain('<option value="identicon">identicon</option>')
    expect(html).toContain('data-api-send')
    expect(html).toContain('Copy as curl')
    expect(html).not.toContain('Include my token and secrets')
    expect(html).toContain('Make a token for this')
    expect(html).toContain('data-tooltip="Back to the list"')
  })
})

describe('palette markup', () => {
  const doc = useApiDoc.getInitialState()
  const savedDoc = { ...doc }
  const index = useIndexStatus.getInitialState()
  const savedIndex = { ...index }

  afterEach(() => {
    Object.assign(doc, savedDoc)
    Object.assign(index, savedIndex)
    closePalette()
    setPalette({ open: false, text: '', view: { kind: 'list' } })
    setState({ guest: false, me: null, streamer: saved.streamer })
  })

  const list = (text: string) => {
    setPalette({ open: true, text, view: { kind: 'list' } })
    return renderToStaticMarkup(<PaletteHost />)
  }

  function expectSelection(html: string) {
    const input = html.match(/<input[^>]*role="combobox"[^>]*>/)?.[0] ?? ''
    const target = input.match(/aria-activedescendant="([^"]+)"/)?.[1]
    const listId = input.match(/aria-controls="([^"]+)"/)?.[1]
    expect(target).toBeTruthy()
    expect(listId).toBeTruthy()
    const box = html.match(/<div[^>]*role="listbox"[^>]*>/)?.[0] ?? ''
    expect(box).toContain(`id="${listId}"`)
    const selected = html.match(/<div[^>]*aria-selected="true"[^>]*>/g) ?? []
    expect(selected).toHaveLength(1)
    expect(selected[0]).toContain(`id="${target}"`)
    expect(selected[0]).toContain('role="option"')
    expect(selected[0]).toContain('bg-primary-container')
    for (const option of html.matchAll(/<div[^>]*role="option"[^>]*>(.*?)<\/div>/gs)) {
      expect(option[1]).not.toMatch(/<(button|a|input|select|textarea)\b|role="button"/)
    }
  }

  test('the active help result is visible, noninteractive and named by the combobox', () => {
    setState({ me: me('reader'), guest: false })
    const html = list('?')
    expectSelection(html)
    expect(html).toContain('aria-modal="true"')
    expect(html).toContain('aria-label="Close command palette"')
    expect(html).toContain('data-palette-editor')
    expect(html).toContain('aria-label="Search or run a command"')
    expect(html).toContain('Use up and down arrows')
    expect(html).toContain('data-palette-item="help_commands"')
    const toolbar = html.match(/<div[^>]*role="toolbar"[^>]*>(.*?)<\/div>/s)?.[1] ?? ''
    expect(toolbar.match(/tabindex="0"/gi)).toHaveLength(1)
    expect(toolbar).toContain('aria-pressed="true"')
    expect(html).toContain('<option value="?" selected="">? Help</option>')
  })

  test('the editor and result icons share an inset and selection reserves the return key column', () => {
    const html = list('?')
    expect(html).toMatch(
      /px-\(--space-md\)[^>]*><label data-palette-editor[^>]*px-\(--space-sm\)[^>]*gap-\(--space-sm\)[^>]*><svg[^>]*width="18"/
    )
    expect(html).toMatch(
      /role="option"[^>]*px-\(--space-md\)[^>]*gap-\(--space-sm\)[^>]*><svg[^>]*width="18"/
    )
    expect(html).toContain('@max-xs:line-clamp-3 @xs:truncate')
    const options = [
      ...html.matchAll(
        /<div[^>]*role="option"[^>]*aria-selected="(true|false)"[^>]*>(.*?)<\/div>/gs
      ),
    ]
    expect(options.length).toBeGreaterThan(1)
    for (const [, selected, body] of options) {
      const marker = body.match(/<svg[^>]*lucide-corner-down-left[^>]*>/)?.[0]
      expect(marker).toContain('width="16"')
      expect(marker?.includes('invisible')).toBe(selected === 'false')
    }
  })

  test('the place picker joins the same keyboard and short-screen layout while results load', () => {
    const html = renderToStaticMarkup(
      <PaletteLinks draft={{ identity: null, available: () => true, insert: () => true }} />
    )
    const field = html.match(/<input[^>]*role="combobox"[^>]*>/)?.[0] ?? ''
    expect(html).toContain('data-palette-editor')
    expect(field).toContain('data-palette-input')
    expect(field).toContain('aria-label="Search places"')
    expect(field).toContain('app-target min-h-11')
    expect(field).not.toContain('aria-activedescendant')
    const listId = field.match(/aria-controls="([^"]+)"/)?.[1]
    expect(html).toContain(`role="listbox" id="${listId}" aria-label="Places" aria-busy="true"`)
    expect(html).toContain('overflow-y-auto overscroll-contain')
    expect(html).toContain('Loading places…')
  })

  test('scope names the actor without exposing the name in streamer mode', () => {
    setState({ me: me('private_reader'), guest: false, streamer: false })
    expect(list('?')).toContain('private_reader')
    setState({ streamer: true })
    const hidden = list('?')
    expect(hidden).toContain('Current account')
    expect(hidden).not.toContain('private_reader')
  })

  test('no-match recovery and indexing updates are outside an empty result list', () => {
    const empty = list('#zzzzzzzzzzzzzzz')
    expect(empty).not.toContain('aria-activedescendant=')
    expect(empty).toContain('No results in Channels.')
    expect(empty).toContain('Remove filter')
    expect(empty).toContain('Search help')
    expect(empty).toMatch(/role="listbox"[^>]*><\/div>/)
    Object.assign(index, { state: 'backfilling', mode: 'full' })
    const pending = list('zzzzzzzzzzzzzzz')
    expect(pending).toContain('No matches yet.')
    expect(pending).toContain('Indexing messages.')
    expect(pending).not.toContain('No results found.')
  })

  test('API loading and retry never report empty results while waiting', () => {
    setState({ me: me('reader'), guest: false })
    Object.assign(doc, { loading: true, error: null })
    const loading = list('/zzzzzzzzzzzzzzz')
    expect(loading).toContain('aria-busy="true"')
    expect(loading).toContain('Loading the API')
    expect(loading).not.toContain('No results')
    Object.assign(doc, { loading: false, error: 'Unable to load the API.' })
    const failed = list('/zzzzzzzzzzzzzzz')
    expect(failed).toContain('role="alert"')
    expect(failed).toContain('Try again')
    expect(failed).not.toContain('No results')
  })

  test('action arguments expose a valid selection only for a matching choice', () => {
    const arg = {
      placeholder: 'Choose a destination',
      choices: [
        { label: 'Garden', value: 'garden', subtitle: 'Plant care' },
        { label: 'Office', value: 'office', subtitle: 'Work' },
      ],
    }
    const item: PaletteItem = {
      title: 'Move',
      group: 'commands',
      id: 'move',
      arg,
      steps: [arg, { placeholder: 'Enter a name' }],
      initial: ['plant'],
      run: () => {},
    }
    setPalette({ open: true, view: { kind: 'arg', item } })
    const html = renderToStaticMarkup(<PaletteHost />)
    expectSelection(html)
    expect(html).toContain('aria-label="Back"')
    expect(html).toContain('1 of 2')
    expect(html).toContain('Garden')
    expect(html).toContain('Plant care')
    expect(html).not.toContain('Office')
    expect(html).toContain('data-palette-editor')
    setPalette({ view: { kind: 'arg', item: { ...item, initial: [] } } })
    const all = renderToStaticMarkup(<PaletteHost />)
    expectSelection(all)
    expect(all.match(/lucide-corner-down-left/g)).toHaveLength(2)
    expect(all.match(/lucide-corner-down-left invisible/g)).toHaveLength(1)
    setPalette({ view: { kind: 'arg', item: { ...item, initial: ['missing'] } } })
    const empty = renderToStaticMarkup(<PaletteHost />)
    expect(empty).toContain('No matching choices.')
    expect(empty).not.toContain('aria-activedescendant=')
  })

  test('members get the API chip; guests get no chip and no console, even when asked', () => {
    setState({ me: me('alice'), guest: false })
    setPalette({ open: true, text: '/', view: { kind: 'list' } })
    expect(renderToStaticMarkup(<PaletteHost />)).toContain('data-tooltip="API (/)"')
    setState({ me: null, guest: true })
    setPalette({ open: true, text: '/', view: { kind: 'api', op: 'delete_message' } })
    const html = renderToStaticMarkup(<PaletteHost />)
    expect(html).toContain('data-palette-input')
    expect(html.includes('data-tooltip="API (/)"')).toBe(false)
    expect(html.includes('data-api-console')).toBe(false)
    expect(html.includes('Loading the API')).toBe(false)
    expect(html).not.toContain('<option value="/">')
    expect(html).toContain('Guest')
  })
})

describe('palette settings markup', () => {
  test('three index modes for members, no Full for guests', () => {
    setState({ me: me('alice'), guest: false })
    const member = renderToStaticMarkup(<PaletteSettingsSection />)
    for (const label of ['Off', 'Loaded only', 'Full', 'Clear index', 'Size'])
      expect(member).toContain(label)
    setState({ me: null, guest: true })
    const guest = renderToStaticMarkup(<PaletteSettingsSection />)
    expect(guest.includes('>Full<')).toBe(false)
    expect(guest).toContain('Guests can index in memory only.')
  })
})
