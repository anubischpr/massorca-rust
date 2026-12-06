#!/usr/bin/env sh
# Optional pre_tool_use guard hook for poteto.poteto-guard.
# Reads MassOrca hook JSON from stdin and exits 0 unless strict mode blocks an unsafe pattern.

set -eu

payload="$(cat)"
case "${payload}" in
  *'"strict_guardrails":true'*|*'"guard_mode":"strict"'*)
    strict=1
    ;;
  *)
    strict=0
    ;;
esac

if [ "${strict}" -eq 1 ]; then
  case "${payload}" in
    *'eslint-disable'*|*'#[allow(warnings)]'*)
      printf '%s\n' "poteto-guard: bare warning suppression blocked in strict mode" >&2
      exit 2
      ;;
  esac
fi

exit 0
