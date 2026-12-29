import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AppBuilder } from '../../components/apps/builder'
import { BuilderReview } from '../../components/apps/builder_review'
import { Permissions, RuleTester } from '../../components/apps/builder_rules'
import { BuilderPreview } from '../../components/apps/builder_preview'
import { appTemplates } from '../apps/templates'

const callbacks = { onSave: async () => {}, onCancel: () => {} }

test('new drafts offer file and share imports without an install action', () => {
  const html = renderToStaticMarkup(<AppBuilder {...callbacks} />)
  expect(html).toContain('accept=".rchat-app"')
  expect(html).toContain('App share string')
  expect(html).toContain('Start from scratch')
  expect(html).not.toContain('Save app')
  expect(html).not.toContain('Local preview')
  for (const app of appTemplates) expect(html).toContain('Use ' + app.name)
})

test('published definitions open as a new version with labelled controls and a local preview', () => {
  const html = renderToStaticMarkup(<AppBuilder initial={appTemplates[0]} {...callbacks} />)
  expect(html).toMatch(/<fieldset[^>]*@container[^>]*wrap-anywhere/)
  expect(html).toMatch(/grid-cols-1[^>]*@2xl:grid-cols-2/)
  expect(html).toMatch(/grid-cols-1[^>]*@sm:grid-cols-2/)
  for (const text of [
    'App ID',
    'Author name',
    '1.0.1',
    'Field type',
    'Add collection',
    'Required',
    'Rules',
    'Layout',
    'JSON',
    'Unverified',
    'Local preview',
    'Export .rchat-app',
    'Review update',
  ])
    expect(html).toContain(text)
  expect(html).not.toContain('Remove field')
  expect(html).not.toContain('Remove collection')
  expect(html).not.toContain('Add index')
})

test('editing published rules preserves masks while allowing new edit rules', () => {
  const collection = appTemplates[0].collections[0]
  const html = renderToStaticMarkup(
    <Permissions
      collection={collection}
      original={collection}
      roles={[]}
      change={() => {}}
      setRoles={() => {}}
    />
  )
  expect(html).not.toContain('Add visibility rule')
  expect(html).toContain('Add edit rule')
  expect(html).toContain('Visibility rules can only be added to new collections.')
})

test('all example layouts render using synthetic data and escape authored text', () => {
  for (const app of appTemplates) {
    for (const page of app.pages) {
      const collection = app.collections.find(c => c.name === page.view.collection)!
      const html = renderToStaticMarkup(
        <BuilderPreview app={{ ...app, name: '<img src=x>' }} page={page} collection={collection} />
      )
      expect(html).toContain('Sample data only')
      expect(html).not.toContain('<img src=x>')
      expect(html).toContain('Unverified')
    }
  }
})

test('permissions have plain choices, expression controls, mask help and a member test', () => {
  const collection = appTemplates[0].collections[0]
  const html = renderToStaticMarkup(
    <>
      <Permissions collection={collection} roles={[]} change={() => {}} setRoles={() => {}} />
      <RuleTester collection={collection} roles={[]} />
    </>
  )
  for (const label of [
    'Who can see',
    'Who can create',
    'Who can delete',
    'Who can edit',
    'Edit as text',
    'Add visibility rule',
    'Rule tester',
    'View as',
    'This person wrote the record',
  ])
    expect(html).toContain(label)
})

test('install requires a separate review with author and permissions', () => {
  const app = appTemplates.find(a => a.id === 'classroom')!
  const html = renderToStaticMarkup(
    <BuilderReview
      app={app}
      changes={[]}
      error={null}
      busy={false}
      back={() => {}}
      save={() => {}}
    />
  )
  expect(html).toContain('Back to editor')
  expect(html).toMatch(/<h3[^>]*focus-visible:outline-2[^>]*>Review installation/)
  expect(html).toContain('Unverified')
  expect(html).toContain('author == me || me.admin')
  expect(html).toContain('Install app')
  expect(html).toContain('Admins')
})

test('review discloses automation, permanent deletion, plugin needs and migration impact', () => {
  const app = structuredClone(appTemplates[0])
  app.collections[0].prune = { keep: 'newest', n: 12 }
  app.collections[0].emits = [{ on: ['update'], action: 'recount' }]
  app.actions = [
    {
      name: 'recount',
      label: 'Recount answers',
      scope: 'app',
      args: [],
      rule: 'me.admin',
      authority: 'invoker',
      code: { lang: 'wasm', src: 'binary-data' },
      creates: ['answers'],
      mutate: ['delete'],
    },
  ]
  app.requires = { plugin: { id: 'tools', version: '1.0.0', reason: 'Render a grid' } }
  const html = renderToStaticMarkup(
    <BuilderReview
      app={app}
      initial={appTemplates[0]}
      changes={[]}
      migration={{
        revision: 1,
        default_records: 76,
        new_indexes: 2,
        changes: ['actions'],
        risks: ['actions.recount'],
        confirmation: 'private-receipt',
      }}
      error={null}
      busy={false}
      back={() => {}}
      save={() => {}}
    />
  )
  for (const label of [
    'Records receiving defaults · 76',
    'New indexes · 2',
    'actions.recount',
    'Recount answers',
    'isolated WebAssembly',
    'run recount',
    'permanently',
    'Required plugin',
    'Render a grid',
  ])
    expect(html).toContain(label)
  expect(html).not.toContain('binary-data')
  expect(html).not.toContain('private-receipt')
})

test('sample forms include required fields and use the same typed inputs as installed forms', () => {
  const app = appTemplates[0]
  const collection = app.collections[0]
  const page = {
    ...app.pages[0],
    view: { c: 'form', collection: collection.name, fields: ['due'] },
  }
  const html = renderToStaticMarkup(
    <BuilderPreview app={app} page={page} collection={collection} />
  )
  expect(html).toContain('title (required)')
  expect(html).toContain('status (required)')
  expect(html).toContain('Choose an option')
  expect(html).toContain('type="datetime-local"')
  expect(html).toMatch(/<div[^>]*col-span-full[^>]*><label[^>]*>due/)
  expect(html).not.toContain('details')
  expect(html).toContain('type="submit"')
})
