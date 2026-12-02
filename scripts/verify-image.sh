#!/usr/bin/env bash
set -euo pipefail

mode=${1:?Expected inspect or required}
ref="${IMAGE:?}:${TAG:?}"
manifest=$(mktemp)
errors=$(mktemp)
trap 'rm -f -- "$manifest" "$errors"' EXIT

if ! docker buildx imagetools inspect --raw "$ref" >"$manifest" 2>"$errors"; then
    if [[ "$mode" == inspect ]] && grep -Eqi 'manifest unknown|manifest.*not found|: not found' "$errors"; then
        echo 'exists=false' >>"$GITHUB_OUTPUT"
        exit 0
    fi
    cat "$errors" >&2
    exit 1
fi

jq -e --arg tag "$TAG" --arg revision "${REVISION:?}" '
    .annotations["org.opencontainers.image.version"] == $tag and
    .annotations["org.opencontainers.image.revision"] == $revision and
    ([.manifests[] | select(.platform.os == "linux") | .platform.architecture] | sort) == ["amd64", "arm64"]
' "$manifest" >/dev/null || {
    printf 'Image %s has an unexpected source revision, tag, or platform list.\n' "$ref" >&2
    exit 1
}

if [[ "$mode" == inspect ]]; then
    echo 'exists=true' >>"$GITHUB_OUTPUT"
fi
