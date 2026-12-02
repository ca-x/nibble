# OpenGist behavior in Nibble

Reference checkout `272e300`. The implementation in this repository uses Axum, SeaORM and Git. The frontend is an original React SPA. `rust-anything analyze --lang go --whole-app` mapped 39 units in the reference. Its generated bridge ranks low-level leaf packages first. Run the application-level checks alongside it to cover the Git and database contracts together.

| OpenGist code | Nibble entry point | Evidence |
| --- | --- | --- |
| `internal/git/commands.go` | `rust/app/src/git.rs` | `rust/app/tests/git_compat.rs` covers snapshot history, stale refs, mixed text and binary trees, byte-exact blob downloads, archives and forks. |
| `internal/web/handlers/git` | `rust/app/src/transport.rs` | Real Git smart HTTP and compatibility tests exercise the protocol. |
| `internal/ssh` | `rust/app/src/builtin_ssh.rs` | Real OpenSSH tests exercise a registered key, push, clone and host key persistence. |
| `internal/config`, `docker/entrypoint.sh` | `rust/app/src/config.rs`, `docker/entrypoint.sh` | YAML, `OG_*` aliases, port defaults, volume setup and persistent instance key. |
| `internal/db`, gist handlers | `rust/app/src/db.rs`, `rust/app/src/gists.rs` | Schema version 2 tracks completed migrations. `rust/app/src/tests.rs` covers visibility, multi-file history, comments, starring, forks and write-intent recovery. |
| Account and provider handlers | `rust/app/src/auth.rs`, `rust/app/src/oauth.rs`, `rust/app/src/oidc.rs`, `rust/app/src/totp.rs` | Local accounts, deletion of accounts and their credentials, scoped tokens, SSH keys, OAuth and OpenID Connect sign-in, and TOTP with single-use recovery codes. |
| Search and previews | Gist projection and React workspace | Search scans the text projection, which includes file names and up to 48 KiB of combined file text per snippet. |
| GitHub import | `rust/app/src/github.rs` | Device authorization, encrypted credentials, scheduled pull and explicit push with per-side comparison. |

## Compatibility boundaries

- `--config`, supported OpenGist environment aliases, the Docker data mount, HTTP and SSH ports, and the first-run administrator workflow are available. Nibble supports its own database schema. OpenGist database import and complete compatibility with its YAML key set are pending.
- Browser routes and the JSON response schema use Nibble names. If a tool depends on OpenGist's exact REST payloads or scopes, check Nibble's response before moving the tool. Smart Git uses standard pack transport. HTTP Git is available at `/git/<owner>/<id>.git` and the named OpenGist-style remote path.
- Unlisted snippets are shareable by link. Private snippets require their owner. Imported secret GitHub Gists default to private locally. Push of a local private snippet requires changing it to unlisted or public with the intended audience in mind.
- Cloning via SSH requires a Nibble-registered key. GitHub imports currently copy the latest gist snapshot, so GitHub's previous revisions do not become Nibble history. Their future synchronized changes produce local commits.
- The history viewer lists binary files and preserves their bytes in raw downloads and ZIP archives. Use Git to edit snippets that contain binary files.
- Remaining feature gaps include passkeys, LDAP, OpenGist invitation management, notebook rendering, full custom theming, Helm, and the original OpenAPI schema. Check the current deployment README for the features wired to supported environment variables.

The [data and version design](docs/design.md) specifies Git and database authority, pending operations, sync conflicts and restore checks.
