#!/bin/sh
# Compatibility entry point. The converter owns preflight, validation and publication.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
exec "$root/foy" convert "$@"
