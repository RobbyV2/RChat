import { definePlugin } from '@rchat/plugin'

export default definePlugin({
  id: 'example-plugin',
  name: 'Example plugin',
  version: '0.1.0',
  permissions: { required: ['storage:local', 'ui:actions'], optional: [] },
  activate: async ({ ui, storage }) => {
    await storage.set('installed', true)
    await ui.toast('Example plugin is ready')
  },
})
