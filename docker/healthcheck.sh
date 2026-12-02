#!/bin/sh
set -eu

port=${NIBBLE_HTTP_PORT:-${OG_HTTP_PORT:-6157}}
url=${NIBBLE_HEALTHCHECK_URL:-http://127.0.0.1:${port}/healthcheck}
exec curl --fail --silent --show-error --max-time 4 --noproxy '*' "$url"
