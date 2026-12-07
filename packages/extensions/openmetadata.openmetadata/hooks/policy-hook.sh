#!/bin/sh
set -eu

# Plain POSIX lifecycle hook for openmetadata.openmetadata.
# Reads bounded JSON context from stdin and exits 0 cleanly for each lifecycle stage.

stage="${1:-${MASSORCA_HOOK_EVENT:-}}"

# Drain stdin so the host pipe writer never sees a broken pipe.
payload=""
if [ ! -t 0 ]; then
  payload="$(cat || true)"
fi

case "$stage" in
  session_start|pre_tool_use|post_tool_use|stop)
    : "${payload}"
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
