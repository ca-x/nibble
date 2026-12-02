#!/usr/bin/env bash
set -euo pipefail

image=${1:?Expected container image}
state=$(mktemp -d)
volume=$(docker volume create)
container=''
cleanup() {
    if [[ -n "$container" ]]; then
        docker rm -f "$container" >/dev/null 2>&1 || true
    fi
    docker volume rm "$volume" >/dev/null 2>&1 || true
    rm -rf -- "$state"
}
trap cleanup EXIT

cat >"$state/config.yml" <<'YAML'
http.port: 6266
YAML
chmod 644 "$state/config.yml"
printf '%s\n' 'OG_HTTP_PORT=6267' >"$state/secrets"
chmod 644 "$state/secrets"

start() {
    container=$(docker run --detach --publish 127.0.0.1::6267 \
        --volume "$volume:/opengist" \
        --volume "$state/config.yml:/config.yml:ro" \
        --volume "$state/secrets:/run/secrets/opengist_secrets:ro" \
        --env NIBBLE_HEALTHCHECK_URL=http://127.0.0.1:6267/healthcheck \
        "$@" "$image")
    address=$(docker port "$container" 6267/tcp)
    deadline=$((SECONDS + 25))
    until curl --max-time 2 --fail --silent "http://$address/healthcheck" >/dev/null; do
        if (( SECONDS >= deadline )); then
            docker logs "$container" >&2
            return 1
        fi
        sleep 1
    done
    docker exec "$container" /usr/local/bin/healthcheck.sh
}

start --env UID=10028 --env GID=10028
[[ $(docker exec "$container" awk '/^Uid:/ {print $2}' /proc/1/status) == 10028 ]]
curl --fail --silent --show-error "http://$address/api/session" | jq -e '.user == null' >/dev/null
printf '{"username":"container-proof","%s":"not-used-outside-this-test"}' pass'word' >"$state/register.json"
curl --fail --silent --show-error --cookie-jar "$state/cookies" \
    -H 'Content-Type: application/json' --data-binary "@$state/register.json" \
    "http://$address/api/auth/register" | jq -e '.username == "container-proof"' >/dev/null
curl --fail --silent --show-error --cookie "$state/cookies" \
    -H 'Content-Type: application/json' \
    --data '{"title":"Docker smoke test","description":"Volume persistence","visibility":"private","topics":[],"files":{"test.txt":"Hello from Docker"}}' \
    "http://$address/api/gists" >"$state/snippet.json"
snippet=$(jq -er '.id' "$state/snippet.json")
docker rm -f "$container" >/dev/null
container=''

start --user 10028:10028
curl --fail --silent --show-error --cookie "$state/cookies" "http://$address/api/gists/$snippet" |
    jq -e '.files["test.txt"] == "Hello from Docker"' >/dev/null
