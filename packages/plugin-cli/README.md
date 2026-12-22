# Plugin command line tools

Run the commands from the repository with `bun run plugin <command> [path]`.

- `new <id> [directory]` creates a plugin project from the template.
- `doctor [directory]` checks the project layout and local SDK dependencies.
- `check [directory]` checks the manifest fields.
- `plan [directory]` writes a deterministic `rchat-build.json` with the worker entry and hash.
- `export [directory] [file]` writes a deterministic `.rchat-plugin` archive containing the
  manifest, build plan and worker.
- `keygen [file]` creates a private signing key file.

The export command uses `dist/worker.js`, `worker.js`, or the source worker under `src/` or
`web/`. Build or bundle the worker before exporting when it uses TypeScript or package imports.
