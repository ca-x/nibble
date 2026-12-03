#!/usr/bin/env bash
set -euo pipefail

mode=${1:?Expected inspect, required, or staged}
ref="${IMAGE:?}:${TAG:?}"

verify() {
    jq -e --arg tag "$TAG" --arg revision "${REVISION:?}" \
        --arg amd64 "${AMD64_MANIFEST:-}" --arg arm64 "${ARM64_MANIFEST:-}" '
        .annotations["org.opencontainers.image.version"] == $tag and
        .annotations["org.opencontainers.image.revision"] == $revision and
        ([.manifests[] | select(.platform.os == "linux") | .platform.architecture] | sort) == ["amd64", "arm64"] and
        ($amd64 == "" or any(.manifests[]; .platform.os == "linux" and .platform.architecture == "amd64" and .digest == $amd64)) and
        ($arm64 == "" or any(.manifests[]; .platform.os == "linux" and .platform.architecture == "arm64" and .digest == $arm64))
    ' >/dev/null || {
        printf 'Image %s has an unexpected source revision, tag, platform list, or manifest digest.\n' "$ref" >&2
        return 1
    }
}

case "$mode" in
    staged)
        : "${AMD64_MANIFEST:?Expected the tested amd64 digest}" "${ARM64_MANIFEST:?Expected the tested arm64 digest}"
        verify
        exit
        ;;
    inspect|required) ;;
    *) printf 'Unknown image verification mode: %s\n' "$mode" >&2; exit 2 ;;
esac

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

verify <"$manifest"

if [[ "$mode" == inspect ]]; then
    echo 'exists=true' >>"$GITHUB_OUTPUT"
fi
