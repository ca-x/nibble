# Nibble

<img src="icon.png" alt="Nibble icon" width="72">

[简体中文](README.zh-CN.md)

Nibble is a self-hosted Git snippet library. Edit snippets in a browser or with Git, browse revisions, and connect a GitHub account to import or publish Gists.

New snippets start with `snippet.md`. Write and preview Markdown in the editor, or change the file extension to edit another language. The file view highlights source files and Markdown code blocks.

Settings offers English and Simplified Chinese, plus system, light, and dark appearance.

The history viewer opens a specific Git commit and offers downloads for its binary files. Clone mixed text and binary snippets to edit their files with Git.

<p>
  <img src="docs/screenshots/desktop-library.png" alt="Snippet library on desktop" width="720">
  <img src="docs/screenshots/mobile-library.png" alt="Snippet library on mobile" width="216">
</p>

[Desktop settings](docs/screenshots/desktop-settings.png) · [Mobile snippet](docs/screenshots/mobile-gist.png) · [Mobile settings](docs/screenshots/mobile-settings.png)

The screenshots are for the `v0.1.0` validation phase. Verify them against the release build before submitting the store listings.

## Run with Docker

The first release is planned for `v0.1.0`. The Docker and binary commands below use the release artifacts once they are public.

```sh
docker run -d --name nibble \
  --restart unless-stopped \
  -p 6157:6157 -p 2222:2222 \
  -v "$HOME/.nibble:/opengist" \
  ghcr.io/ca-x/nibble:v0.1.0
```

Open `http://localhost:6157`. The first local account becomes the administrator. Remove the `2222` port mapping and set `OG_SSH_GIT_ENABLED=disabled` if you only use Git over HTTP. The `latest` tag tracks the latest stable GitHub release.

The [Compose file](deploy/compose.yml) uses the `/opengist` mount that OpenGist uses. Nibble has its own database schema and Git storage layout. Use a separate directory for a new installation.

- Set `UID` and `GID` to choose the application user when the container starts as root. Both default to `1000`.
- To run rootless, set `user: "1000:1000"` in Compose and ensure that identity can write the host data directory.
- Mount YAML at `/config.yml:ro` and environment assignments at `/run/secrets/opengist_secrets:ro`. The entrypoint sources this secrets file as shell syntax. Keep it under administrator control.
- The Docker health check calls `GET /healthcheck` on `127.0.0.1:6157` by default and reads `NIBBLE_HTTP_PORT` or `OG_HTTP_PORT` from the container environment. If the internal address or port is configured only in YAML or the secrets file, set `NIBBLE_HEALTHCHECK_URL` in the container environment to the matching local URL, including `/healthcheck`.

## Run a binary

Download the archive for your system from [GitHub Releases](https://github.com/ca-x/nibble/releases) and verify it against the release's `SHA256SUMS`. Linux and macOS releases use `.tar.gz`, and Windows releases use `.zip`. Each supports amd64 and arm64. Git 2.28 or later must be available on `PATH`.

```sh
./nibble
./nibble --config /path/to/config.yml
```

On Windows, run `nibble.exe`. Nibble stores data in `~/.nibble` by default and listens on port `6157`. Set `http.host: 127.0.0.1` to restrict a local instance to your machine.

## Configuration

Set options in YAML or with environment variables. For the same key, Nibble checks `NIBBLE_*` first, then `OG_*`, then YAML. The table uses one environment alias for each option. The corresponding prefix works for the same key.

| YAML key | Environment variable | Default or purpose |
| --- | --- | --- |
| `data-dir` | `NIBBLE_DATA_DIR` | `~/.nibble` for a binary installation. The container sets `OG_OPENGIST_HOME=/opengist`. |
| `opengist-home` | `OG_OPENGIST_HOME` | Compatibility alias for the data directory. |
| `db-uri` | `OG_DB_URI` | `nibble.db` in the data directory. Also accepts PostgreSQL and MySQL URLs. |
| `sqlite.journal-mode` | `OG_SQLITE_JOURNAL_MODE` | `WAL` for SQLite. |
| `secret-key` | `OG_SECRET_KEY` | Uses the persistent `instance.key` file unless configured. Preserve this key when migrating data. |
| `external-url` | `OG_EXTERNAL_URL` | Set the public HTTP(S) origin when using a reverse proxy. |
| `oidc.discovery-url` | `OG_OIDC_DISCOVERY_URL` | OpenID Provider discovery URL ending in `/.well-known/openid-configuration`. |
| `oidc.client-key` | `OG_OIDC_CLIENT_KEY` | OpenID Connect client ID. |
| `oidc.secret` | `OG_OIDC_SECRET` | Client secret when the OpenID Connect provider requires one. |
| `oidc.provider-name` | `OG_OIDC_PROVIDER_NAME` | Sign-in button label. Defaults to `OpenID Connect`. |
| `oidc.group-claim-name` | `OG_OIDC_GROUP_CLAIM_NAME` | Optional group claim and requested scope. |
| `oidc.admin-group` | `OG_OIDC_ADMIN_GROUP` | Optional group that grants administrator privileges at sign-in. |
| `http.host` | `OG_HTTP_HOST` | `0.0.0.0` |
| `http.port` | `OG_HTTP_PORT` | `6157` |
| `http.git-enabled` | `OG_HTTP_GIT_ENABLED` | `true` |
| `ssh.host` | `OG_SSH_HOST` | `0.0.0.0` |
| `ssh.port` | `OG_SSH_PORT` | `2222` |
| `ssh.git-enabled` | `OG_SSH_GIT_ENABLED` | `builtin`, `host`, or `disabled`. |
| `require-login` | `OG_REQUIRE_LOGIN` | Requires sign-in for browsing. |
| `disable-signup` | `OG_DISABLE_SIGNUP` | Closes registration after the first account. |
| `disable-comments` | `OG_DISABLE_COMMENTS` | Disables comments. |
| `disable-file-upload` | `OG_DISABLE_FILE_UPLOAD` | Disables file upload. |
| `admin.username` | `NIBBLE_ADMIN_USERNAME` | Initial administrator username for unattended setup. |
| `admin.password` | `NIBBLE_ADMIN_PASSWORD` | Initial administrator credential. Set both bootstrap variables together. |
| `github.device-client-id` | `NIBBLE_GITHUB_DEVICE_CLIENT_ID` | GitHub OAuth App client ID for device authorization. |
| `custom.name` | `OG_CUSTOM_NAME` | Instance name. |
| `log-level` | `OG_LOG_LEVEL` | `info` |

Nibble accesses SQLite, PostgreSQL, and MySQL through SeaORM. Database URLs use `postgres://user@host/database` or `mysql://user@host/database`. With SQLite the database lives alongside the Git repositories and installation key in the data directory. Use one active Nibble instance per data directory. Back up the database, repositories and key at the same point. Stop writes during the snapshot, or use coordinated snapshots if the database is external.

The database schema is at version 2. Nibble records completed upgrades and rejects databases written by a newer schema. Git stores file bytes and history. SeaORM stores current permissions, metadata and synchronization state. [Data and version design](docs/design.md)

## Sign-in and account security

To enable OpenID Connect, configure the discovery URL and client ID, set `external-url` to the public origin, and register `<external-url>/oauth/openid-connect/callback` with the provider. New identities follow the instance registration policy. Matching the configured administrator group grants a persistent Nibble administrator role at sign-in.

In **Settings → Security**, turn on two-factor authentication and scan the QR code or enter the key in a TOTP app. Save the five single-use recovery codes shown at setup. A fresh authenticator code or recovery code can replace the set or disable the factor. Sign-in requires the second step when the factor is enabled.

The account deletion API, `DELETE /api/settings/account`, requires a signed-in browser session and the username in the JSON `confirmation` field. Deletion revokes local credentials and removes owned snippets from the library. Nibble protects the last administrator account.

## GitHub Gist sync

Create a [GitHub OAuth App](https://github.com/settings/developers), enable Device Flow and set its client ID. In Nibble, open **Settings → GitHub**, start the connection, and confirm the displayed code on GitHub. GitHub authorizes Gist access with the `gist` scope.

Use **Pull from GitHub** for an immediate import or enable automatic pulls in Settings. Open a local snippet and explicitly select the push action to publish it to GitHub. Nibble reports a conflict when both copies have changed since their last common version.

## Build from source

Install Rust 1.89 or later, Node.js 24, npm and Git 2.28 or later.

```sh
npm --prefix web ci
npm --prefix web run build
cargo run -- --config docker/config.yml
```

`cargo build --locked --release -p nibble` builds a release binary with the contents of `web/dist` embedded. Build a local image with `docker build -t nibble .` and smoke-test it with `scripts/test-container.sh nibble`. The tag workflow checks the tag against the Cargo version, publishes the linux/amd64 and linux/arm64 image, and attaches six binary archives and `SHA256SUMS` to the GitHub Release.

## LazyCat

The amd64 LazyCat package uses `community.lazycat.app.nibble` and the current LazyCat account for sign-in. It requires LazyCat OS 1.5 or later with browser and request inject support. Set the optional GitHub OAuth client ID during installation to enable Gist sync. Use a standalone installation for built-in Git SSH or for links reachable without a LazyCat account.

### Publisher handoff

1. Once the GitHub Release and image are ready, make the GHCR package public and check that the release tag is visible without signing in. The validation workflow checks the image's source revision and both Linux platforms. The first store rollout is pinned to `v0.1.0`.
2. Run `bash scripts/prepare-lazycat.sh` and `lzc-cli project build -o /tmp/nibble-v0.1.0.lpk` from the repository root. Install the test package on an amd64 LazyCat device that can reach the public GHCR image. Confirm gateway sign-in and persistence after restarting. In the snippet editor, open files from the computer and from LazyCat. Download an individual file and a snippet ZIP, then save them locally and to a writable shared LazyCat directory. Verify that the shared-directory write uses `/__lazycat_file_bridge/` and the selector-provided `Owner` header. Review the linked store screenshots against this build. [LazyCat file picker documentation](https://developer.lazycat.cloud/lazycat-file-picker-auto-intercept)
3. From `main`, dispatch `lazycat.yml` with `release-tag=v0.1.0`. `dry-run` defaults to on and inspects the plan. After the device checks, enable `device-verified` and turn off `dry-run` to copy the image to `registry.lazycat.cloud`, verify `community.lazycat.app.nibble-v0.1.0.lpk`, and submit the same package to the official and MiaoMiao stores. The official listing goes through review.
4. For a later rollout, update the LazyCat workflow's accepted tag and the image filter in `.github/lazycat-action.yml` together, then repeat the device checks for that tag.

| GitHub Actions secret | Purpose |
| --- | --- |
| `LZC_API_TOKEN` | LazyCat developer PAT for registry delivery and official submissions. |
| `APPSTORE_URL` | MiaoMiao store URL. |
| `APPSTORE_TOKEN` | MiaoMiao store publishing token. |
| `LZC_API_HOST` | Optional developer API hostname override. |
| `APP_ID` | Optional MiaoMiao application ID. Omit for exact package matching. |
| `PRIVATE_STORE_GROUP_CODES` | Optional MiaoMiao access groups. |

## License

Nibble is licensed under [Apache 2.0](LICENSE). [OpenGist](https://github.com/thomiceli/opengist) is the behavior and deployment reference.
