# Plugin command line tools

Run the commands from the repository with `bun run plugin <command> [path]`.

- `new <id> [directory]` creates a plugin project from the template.
- `doctor [directory]` checks the project layout and local SDK dependencies.
- `check [directory]` checks the manifest fields.
- `plan [directory]` writes a deterministic `rchat-build.json` with the worker entry and hash.
- `export [directory] [file] [key]` writes a deterministic `.rchat-plugin` archive containing the
  manifest, build plan and worker. When `key` is supplied, it also writes the Ed25519 `SIGNATURE`
  entry expected by the app.
- `sign [file] [key] [output]` signs an existing package. The unsigned package is left untouched and
  the default output is `<file>.signed.rchat-plugin`.
- `verify [file]` checks the canonical manifest, Ed25519 signature, and every file hash in the
  package. It exits with status 2 when any check fails.
- `keygen [file]` creates a private signing key file with mode `0600`. The file contains one
  unpadded base64url-encoded 32-byte Ed25519 seed and is refused when it already exists.

The export command uses `dist/worker.js`, `worker.js`, or the source worker under `src/` or
`web/`. Build or bundle the worker before exporting when it uses TypeScript or package imports.

For local Rust compilation, see [Building a Rust plugin in a browser](browser-rust.md).
The CLI's JavaScript `plan` command does not resolve Rust dependencies.
