# Main justfile - imports the jfiles justfile

import "jfiles/justfile"

@default:
    @echo "Justfiles"
    @echo "================"
    @just --list

# Build the Python client into a private virtual environment.
py:
    {{if os() == "windows" { "python" } else { "python3" }}} crates/client-py/install.py
