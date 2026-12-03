# OpenGist behavior in Nibble

Reference checkout `272e300`. The implementation in this repository uses Axum, SeaORM and Git. The frontend is an original React SPA. `rust-anything analyze --lang go --whole-app` mapped 39 units in the reference. Its generated bridge ranks low-level leaf packages first. Run the application-level checks alongside it to cover the Git and database contracts together.

| OpenGist code | Nibble entry point | Evidence |
| --- | --- | --- |
| `internal/git/commands.go` | `rust/app/src/git.rs` | `rust/app/tests/git_compat.rs` covers snapshot history, stale refs, mixed text and binary trees, byte-exact blob downloads, archives and forks. |
| `internal/web/handlers/git` | `rust/app/src/transport.rs`, `rust/app/src/git/names.rs` | Real Git smart HTTP tests cover named initialization, push options, historical aliases and clone permissions. |
| `internal/ssh` | `rust/app/src/builtin_ssh.rs` | Real OpenSSH tests exercise a registered key, push, clone and host key persistence. |
| `internal/config`, `docker/entrypoint.sh` | `rust/app/src/config.rs`, `docker/entrypoint.sh` | YAML, `OG_*` aliases, port defaults, volume setup and persistent instance key. |
| `internal/db`, gist handlers | `rust/app/src/db.rs`, `rust/app/src/gists.rs` | Schema version 4 adds owner-scoped Git aliases. `rust/app/src/tests.rs` covers upgrades, visibility, multi-file history, comments, starring, forks and recovery of Web and Git writes. |
| Account and provider handlers | `rust/app/src/auth.rs`, `rust/app/src/auth/`, `rust/app/src/oauth.rs`, `rust/app/src/oidc.rs`, `rust/app/src/totp.rs` | Local accounts, scoped tokens, SSH keys, OAuth and OpenID Connect sign-in, LDAP bind, WebAuthn passkeys, and TOTP with single-use recovery codes. |
| Search and previews | Gist projection and React workspace | Search scans the text projection, which includes file names and up to 48 KiB of combined file text per snippet. |
| GitHub import | `rust/app/src/github.rs` | Device authorization, encrypted credentials, scheduled pull and explicit push with per-side comparison. |

## Compatibility boundaries

- `--config`, supported OpenGist environment aliases, the Docker data mount, HTTP and SSH ports, and the first-run administrator workflow are available. Nibble supports its own database schema. OpenGist database import and complete compatibility with its YAML key set are pending.
- Smart and Dumb HTTP Git are available at `/git/<owner>/<name>.git` and `/<owner>/<name>`. A gist's stable ID also works as its repository name. Browser requests to `/<owner>/<name>` resolve to `/gists/<id>`. `/gists/by-name/<owner>/<name>` also works for usernames that overlap existing app routes. HTTP Git clients can also initialize a repository through the one-time `/init` redirect.
- The REST adapter at `/api/v1` supports gist, comment, star, fork, and current-account writes. The original `/api/user`, `/api/users/{username}` family, and `/api/gists/{uuid}/{sha}` snapshot URLs are also available. Account updates require a session or a token with `all` scope. Renaming an account preserves its existing gist links and Git remotes. See the [parity inventory](docs/opengist-parity.md) for response and route differences.
- Unlisted snippets are shareable by link. Private snippets require their owner. Imported secret GitHub Gists default to private locally. Push of a local private snippet requires changing it to unlisted or public with the intended audience in mind.
- Cloning via SSH requires a Nibble-registered key. GitHub imports currently copy the latest gist snapshot, so GitHub's previous revisions do not become Nibble history. Their future synchronized changes produce local commits.
- The history viewer lists binary files and preserves their bytes in raw downloads and ZIP archives. Use Git to edit snippets that contain binary files.
- Remaining feature gaps include managing bound OAuth accounts, full custom theming, Helm, and complete OpenAPI compatibility. Check the current deployment README for the features wired to supported environment variables.

The [data and version design](docs/design.md) specifies Git and database authority, pending operations, sync conflicts and restore checks.
