#!/usr/bin/env bash
# Start the report generator using the test configuration.
#
# Runs from anywhere — cd's to the project root so the SQLite relative path
# in test/application.toml ("sqlite:test/demo.db") resolves consistently.
#
# Open http://127.0.0.1:18080 once it's listening. The page lists every
# configured connection by its id (the [databases.<id>] key) with live
# online/offline status.

set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export REPORTGEN_CONFIG="test/application.toml"

echo ">> Using config: $REPORTGEN_CONFIG"
echo ">> SMTP config (not yet loaded by the binary): test/smtp.toml"
echo ">> Open http://127.0.0.1:18080 once the server prints 'listening'."
echo

exec cargo run
