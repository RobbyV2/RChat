import type { AppDefinition, Collection, Field } from './installed'

export type Page = AppDefinition['pages'][number]

const own = 'author == me'
const admin = 'me.admin'
const privateResponse = 'author == me || me.admin'

const title: Field = { name: 'title', type: 'text', required: true, max: 160 }
const body: Field = { name: 'body', type: 'markdown', required: true, max: 8000 }

export function newCollection(
  name: string,
  label: string,
  fields: Field[] = [title],
  see = own,
  create = 'true',
  edit = own
): Collection {
  return { name, label, fields, see, create, delete: edit, update: [{ fields: '*', rule: edit }] }
}

export function collectionPage(collection: Collection, c = 'table'): Page {
  const { name, label } = collection
  const title = label || name
  const view: Page['view'] = { c, collection: name, label: title }
  const field = (type: string) => collection.fields.find(f => f.type === type && !f.multiple)?.name
  if (c === 'board') {
    view.column_field = field('choice')
    view.item = { c: 'text', text: '{' + (field('text') || 'id') + '}' }
  } else if (c === 'calendar') {
    view.start = field('time')
    view.title = field('text')
  } else if (c === 'chart') {
    view.kind = 'bar'
    view.x = field('choice') || field('text') || field('number') || field('bool') || field('time')
    view.y = []
  } else if (c === 'form') view.submit = 'Submit'
  return { route: '/' + name, title, view }
}

function template(
  id: string,
  name: string,
  description: string,
  collections: Collection[],
  layouts: Record<string, string> = {}
): AppDefinition {
  return {
    format: 1,
    id,
    name,
    version: '1.0.0',
    description,
    author: { name: 'Examples' },
    collections,
    pages: collections.map(c => collectionPage(c, layouts[c.name])),
  }
}

const reference = (name: string, ref: string, label: string): Field => ({
  name,
  ref,
  label,
  type: 'ref',
  required: true,
})

const oncePerMember = (c: Collection, field: string): Collection => ({
  ...c,
  indexes: [{ name: 'one_per_member', keys: ['author', field], unique: true }],
})

const document = (kind: string): Field => ({ name: 'content', type: 'doc', doc: { kind } })
const announcement = (name: string, label: string, fields: Field[]) =>
  newCollection(name, label, fields, 'true', admin, admin)

// These are plain record workflows. No sample members, service calls or privileged actions.
export const appTemplates: AppDefinition[] = [
  template(
    'board',
    'Board',
    'Track work by status. Everyone can read cards and authors can edit their own.',
    [
      newCollection(
        'cards',
        'Cards',
        [
          title,
          { name: 'status', type: 'choice', required: true, choices: ['To do', 'Doing', 'Done'] },
          { name: 'details', type: 'markdown', max: 4000 },
          { name: 'due', type: 'time' },
        ],
        'true'
      ),
    ],
    { cards: 'board' }
  ),
  template(
    'classroom',
    'Classroom',
    'Admins publish course work. Only the submitting student and admins can read a submission.',
    [
      announcement('courses', 'Courses', [title, { name: 'summary', type: 'text' }]),
      announcement('assignments', 'Assignments', [
        title,
        reference('course', 'courses', 'Course record ID'),
        { name: 'due', type: 'time', required: true },
        body,
      ]),
      oncePerMember(
        newCollection(
          'submissions',
          'Submissions',
          [
            reference('assignment', 'assignments', 'Assignment record ID'),
            { name: 'answer', type: 'markdown', required: true },
          ],
          privateResponse
        ),
        'assignment'
      ),
      announcement('announcements', 'Announcements', [title, body]),
    ],
    { assignments: 'calendar', submissions: 'form' }
  ),
  template(
    'sheet',
    'Sheet',
    'Organize spreadsheets into books. Everyone can read them and authors can edit their own.',
    [
      newCollection('books', 'Books', [title], 'true'),
      newCollection(
        'tabs',
        'Tabs',
        [title, reference('book', 'books', 'Book record ID'), document('sheet')],
        'true'
      ),
    ]
  ),
  template(
    'forms',
    'Forms',
    'Admins post questions. Members can send responses visible to the author and admins.',
    [
      announcement('forms', 'Forms', [title, { name: 'question', type: 'text', required: true }]),
      oncePerMember(
        newCollection(
          'responses',
          'Responses',
          [
            reference('form', 'forms', 'Form record ID'),
            { name: 'answer', type: 'text', required: true, max: 2000 },
            { name: 'follow_up', label: 'Contact me about this answer', type: 'bool' },
          ],
          privateResponse
        ),
        'form'
      ),
    ],
    { responses: 'form' }
  ),
  template(
    'forum',
    'Forum',
    'Share posts and comments with everyone. Votes are visible to their authors and admins.',
    [
      newCollection('communities', 'Communities', [title], 'true'),
      newCollection(
        'posts',
        'Posts',
        [title, reference('community', 'communities', 'Community record ID'), body],
        'true'
      ),
      newCollection(
        'comments',
        'Comments',
        [reference('post', 'posts', 'Post record ID'), body],
        'true'
      ),
      oncePerMember(
        newCollection(
          'votes',
          'Votes',
          [
            reference('post', 'posts', 'Post record ID'),
            { name: 'vote', type: 'choice', choices: ['Up', 'Down'], required: true },
          ],
          privateResponse
        ),
        'post'
      ),
      newCollection('modlog', 'Moderation log', [title, body], admin, admin, admin),
    ]
  ),
  template(
    'office',
    'Office',
    'Keep private documents, spreadsheets and slide decks. Each author sees their own files.',
    [
      newCollection('documents', 'Documents', [title, document('rich')]),
      newCollection('sheets', 'Spreadsheets', [title, document('sheet')]),
      newCollection('presentations', 'Presentations', [title, document('slides')]),
    ]
  ),
  template(
    'poll',
    'Poll',
    'Collect one public vote per member for each proposal. Members can edit their own votes.',
    [
      oncePerMember(
        newCollection(
          'votes',
          'Votes',
          [
            { name: 'proposal', type: 'text', required: true, max: 64 },
            { name: 'vote', type: 'choice', choices: ['Yes', 'No', 'Abstain'], required: true },
          ],
          'true'
        ),
        'proposal'
      ),
    ],
    { votes: 'chart' }
  ),
]

export function blankApp(): AppDefinition {
  const collection = newCollection('items', 'Items')
  return {
    format: 1,
    id: 'my-app',
    name: 'My app',
    version: '1.0.0',
    author: { name: '' },
    collections: [collection],
    pages: [collectionPage(collection)],
  }
}
