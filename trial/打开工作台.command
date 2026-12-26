#!/bin/bash
set -euo pipefail
cd -P "$(dirname "$0")"
exec ./scripts/start-trial-ui.sh
