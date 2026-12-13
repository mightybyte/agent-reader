#!/bin/bash
# Deployment helpers.
# --- Platform detection ---
detect_platform() {
  case "$(uname -s)" in
    Darwin)
      echo macos
      ;;
    Linux|GNU)
      echo linux
      ;;
    *)
      echo unknown
      ;;
  esac
}

function log_message {
  printf '%s\n' "$*" >&2
}

function noop() {
  :
}

# Not a function: a call, and the closing of a subshell.
( detect_platform ) >/dev/null
