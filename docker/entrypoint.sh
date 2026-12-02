#!/bin/sh
set -eu

if [ -f /run/secrets/opengist_secrets ]; then
    set -a
    # shellcheck disable=SC1091
    . /run/secrets/opengist_secrets
    set +a
fi

if [ "$(id -u)" -ne 0 ]; then
    exec nibble "$@"
fi

uid=$(printenv UID || true)
uid=${uid:-1000}
gid=${GID:-1000}
case "$uid" in
    ''|*[!0-9]*) printf '%s\n' 'UID must be a numeric user ID.' >&2; exit 1 ;;
esac
case "$gid" in
    ''|*[!0-9]*) printf '%s\n' 'GID must be a numeric group ID.' >&2; exit 1 ;;
esac

groupmod -o -g "$gid" nibble
usermod -o -u "$uid" -g "$gid" nibble
chown -hR "$uid:$gid" /opengist

exec gosu "$uid:$gid" nibble "$@"
