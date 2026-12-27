# Main justfile - imports the jfiles justfile

import "jfiles/justfile"

@default:
    @echo "Justfiles"
    @echo "================"
    @just --list

# Build the Python client into a private virtual environment.
py:
    {{if os() == "windows" { "python" } else { "python3" }}} crates/client-py/install.py

# Manage the operator's local server plugins.
server-plugins *args:
    bun scripts/server_plugins.ts {{args}}
