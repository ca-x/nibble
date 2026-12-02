#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
content="$root/deploy/lazycat/lazycat-injects"
filename=lzc-file-chooser-inject.js
checksum=4da22e7d0b3167de57a63cb5f31af13a2e98292a17c344ca71bce70331d453b5
source="https://developer.lazycat.cloud/lazycat-injects/$filename"

mkdir -p -- "$content"
if printf '%s  %s\n' "$checksum" "$content/$filename" | sha256sum --check --status 2>/dev/null; then
    exit 0
fi

staged=$(mktemp "$content/.file-picker.XXXXXXXX")
trap 'rm -f -- "$staged"' EXIT
curl --proto '=https' --fail --silent --show-error --location --retry 2 --max-time 60 \
    --output "$staged" "$source"
if ! printf '%s  %s\n' "$checksum" "$staged" | sha256sum --check --status; then
    echo 'The LazyCat file-picker download does not match its pinned SHA256.' >&2
    exit 1
fi
chmod 644 "$staged"
mv -- "$staged" "$content/$filename"
