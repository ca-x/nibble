#!/usr/bin/env bash
set -euo pipefail

: "${RELEASE_TAG:?}"
cd release-assets
shopt -s nullglob
archives=(nibble-"$RELEASE_TAG"-*.zip nibble-"$RELEASE_TAG"-*.tar.gz)
if [[ ${#archives[@]} -ne 6 ]]; then
    echo 'Expected six native release archives.' >&2
    exit 1
fi
sha256sum "${archives[@]}" >SHA256SUMS
sha256sum --check SHA256SUMS

release_status=$(mktemp)
release_error=$(mktemp)
trap 'rm -f -- "$release_status" "$release_error"' EXIT
if ! gh release view "$RELEASE_TAG" --json assets,isDraft >"$release_status" 2>"$release_error"; then
    if ! grep -qi 'release not found' "$release_error"; then
        cat "$release_error" >&2
        exit 1
    fi
    gh release create --verify-tag --generate-notes --draft --title "Nibble $RELEASE_TAG" "$RELEASE_TAG"
    gh release view "$RELEASE_TAG" --json assets,isDraft >"$release_status"
fi

for path in "${archives[@]}" SHA256SUMS; do
    local_digest=$(sha256sum "$path" | cut -d' ' -f1)
    remote=$(jq -r --arg name "$path" '
        [.assets[] | select(.name == $name)] |
        if length == 0 then "" else (.[0].digest // "unknown") end
    ' "$release_status")
    case "$remote" in
        '') gh release upload "$RELEASE_TAG" "$path" ;;
        "sha256:$local_digest") ;;
        *) printf 'Existing asset %s does not have the SHA256 of this build.\n' "$path" >&2; exit 1 ;;
    esac
done

if jq -e '.isDraft' "$release_status" >/dev/null; then
    gh release edit "$RELEASE_TAG" --draft=false
fi
