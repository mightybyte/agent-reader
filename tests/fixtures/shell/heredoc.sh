#!/usr/bin/env bash
# Generated-file helper: writes a small program and a config, then runs it.
set -euo pipefail

log() {
  echo "== $*" >&2
}

write_program() {
  cat > "$1" <<'PROGRAM'
#!/usr/bin/env python3
# not a shell comment, and not a banner
def main() {
    payload() { return 1 }
}
PROGRAM
}

write_config() {
  cat >> "$1" <<-CONFIG
	# indented, tab-stripped terminator
	[section] { key = "value" }
	CONFIG
}

emit_report() {
  cat <<EOF |
PLATFORM: $(uname -s)
STATUS: {ok}
EOF
  log "report written"
}
