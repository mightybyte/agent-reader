#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "$0")/lib/common.sh"
source ./lib/log.sh
. /etc/os-release

WORKDIR="${WORKDIR:-/tmp/work}"

main() {
  log "starting"
}
