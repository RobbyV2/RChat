import type { AdminConfig } from '../../api/gen'

export const accountConfig = (env: string, value: string): AdminConfig => ({
  controls: [
    {
      key: 'default_servers',
      value,
      env,
      pinned: false,
      config: null,
      same: false,
    },
  ],
  mobile_push_applications: null,
  limits: [],
  database: {
    connections: null,
    kind: '',
    light_commits: null,
    online_indexes: [],
    pool: { idle: 0, in_use: 0, max: 0 },
    reader: null,
    replicas: [],
    schema_version: 0,
    statement_timeout_secs: null,
    version: '',
  },
})
