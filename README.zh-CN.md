# Nibble

<img src="icon.png" alt="Nibble 图标" width="72">

[English](README.md)

Nibble 是自托管的 Git 代码片段库。可以在浏览器或 Git 客户端编辑片段、查看历史，还可以连接 GitHub 导入或发布 Gist。

新片段默认打开 `snippet.md`，可以直接编写和预览 Markdown。修改文件扩展名即可切换编辑器语言。阅读区支持源代码和 Markdown 代码块高亮。

设置中可以切换简体中文和英文，以及跟随系统、浅色和暗色外观。

历史面板可以打开指定 Git 提交并下载该版本的二进制文件。包含二进制文件的片段可以克隆到本地，通过 Git 编辑。

<p>
  <img src="docs/screenshots/desktop-library.png" alt="桌面端片段库" width="720">
  <img src="docs/screenshots/mobile-library.png" alt="移动端片段库" width="216">
</p>

[桌面端设置](docs/screenshots/desktop-settings.png) · [移动端片段](docs/screenshots/mobile-gist.png) · [移动端设置](docs/screenshots/mobile-settings.png)

以上为 `v0.1.0` 验证阶段的截图，上架前请用发行版复核。

## 用 Docker 运行

首个版本计划使用 `v0.1.0`。镜像和二进制公开后即可按下文运行。

```sh
docker run -d --name nibble \
  --restart unless-stopped \
  -p 6157:6157 -p 2222:2222 \
  -v "$HOME/.nibble:/opengist" \
  ghcr.io/ca-x/nibble:v0.1.0
```

打开 `http://localhost:6157`。第一个本地账号会成为管理员。只需要 Git HTTP 时，可以移除 `2222` 端口映射，并设置 `OG_SSH_GIT_ENABLED=disabled`。`latest` 跟随最新的 GitHub 稳定发行版。

[Compose 示例](deploy/compose.yml)沿用 OpenGist 的 `/opengist` 挂载位置。Nibble 使用自己的数据库结构和 Git 存储布局，新装时请使用单独的数据目录。

- 容器以 root 启动时，可用 `UID` 和 `GID` 指定实际运行用户，两项默认都是 `1000`。
- 如果需要 rootless 运行，在 Compose 中设置 `user: "1000:1000"`，并确保这个身份能够写入宿主机数据目录。
- 可将配置挂载到 `/config.yml:ro`，环境变量文件挂载到 `/run/secrets/opengist_secrets:ro`。入口脚本按 Shell 语法读取环境变量文件，请由管理员维护。
- Docker 健康检查默认向 `127.0.0.1:6157` 请求 `GET /healthcheck`，可从容器环境读取 `NIBBLE_HTTP_PORT` 或 `OG_HTTP_PORT`。如果监听地址或端口仅写在 YAML 或 secrets 文件里，请通过容器环境变量 `NIBBLE_HEALTHCHECK_URL` 指定带 `/healthcheck` 的本地地址。

## 用二进制运行

从 [GitHub Releases](https://github.com/ca-x/nibble/releases) 下载对应平台的压缩包，并用同一版本的 `SHA256SUMS` 校验。Linux 和 macOS 用 `.tar.gz`，Windows 用 `.zip`，三种系统均有 amd64 和 arm64 版本。系统 `PATH` 需要包含 Git 2.28 或更高版本。

```sh
./nibble
./nibble --config /path/to/config.yml
```

Windows 下运行 `nibble.exe`。默认数据目录为 `~/.nibble`，默认监听端口为 `6157`。只希望本机访问时，可将 `http.host` 设为 `127.0.0.1`。

## 配置

可以使用 YAML 或环境变量。同一配置项的优先级依次为 `NIBBLE_*`、`OG_*`、YAML。下表只列各项的一种前缀，换为另一种前缀也可使用。

| YAML 键 | 环境变量 | 默认值或用途 |
| --- | --- | --- |
| `data-dir` | `NIBBLE_DATA_DIR` | 二进制默认用 `~/.nibble`，容器设置 `OG_OPENGIST_HOME=/opengist`。 |
| `opengist-home` | `OG_OPENGIST_HOME` | 兼容 OpenGist 的数据目录配置。 |
| `db-uri` | `OG_DB_URI` | 默认使用数据目录中的 `nibble.db`，也接受 PostgreSQL 和 MySQL URL。 |
| `sqlite.journal-mode` | `OG_SQLITE_JOURNAL_MODE` | SQLite 默认使用 `WAL`。 |
| `secret-key` | `OG_SECRET_KEY` | 缺省时使用持久化的 `instance.key`。迁移时需保留密钥。 |
| `external-url` | `OG_EXTERNAL_URL` | 使用反向代理时填写公开的 HTTP(S) 源。 |
| `oidc.discovery-url` | `OG_OIDC_DISCOVERY_URL` | OpenID 提供商的发现地址，以 `/.well-known/openid-configuration` 结尾。 |
| `oidc.client-key` | `OG_OIDC_CLIENT_KEY` | OpenID Connect 客户端 ID。 |
| `oidc.secret` | `OG_OIDC_SECRET` | OpenID Connect 提供商要求的客户端密钥。 |
| `oidc.provider-name` | `OG_OIDC_PROVIDER_NAME` | 登录按钮文案，默认为 `OpenID Connect`。 |
| `oidc.group-claim-name` | `OG_OIDC_GROUP_CLAIM_NAME` | 可选的组声明名称，同时作为请求的 scope。 |
| `oidc.admin-group` | `OG_OIDC_ADMIN_GROUP` | 可选。该组成员登录时获得管理员权限。 |
| `http.host` | `OG_HTTP_HOST` | `0.0.0.0` |
| `http.port` | `OG_HTTP_PORT` | `6157` |
| `http.git-enabled` | `OG_HTTP_GIT_ENABLED` | `true` |
| `ssh.host` | `OG_SSH_HOST` | `0.0.0.0` |
| `ssh.port` | `OG_SSH_PORT` | `2222` |
| `ssh.git-enabled` | `OG_SSH_GIT_ENABLED` | `builtin`、`host` 或 `disabled`。 |
| `require-login` | `OG_REQUIRE_LOGIN` | 浏览前需要登录。 |
| `disable-signup` | `OG_DISABLE_SIGNUP` | 创建首个账号后关闭注册。 |
| `disable-comments` | `OG_DISABLE_COMMENTS` | 关闭评论。 |
| `disable-file-upload` | `OG_DISABLE_FILE_UPLOAD` | 关闭文件上传。 |
| `admin.username` | `NIBBLE_ADMIN_USERNAME` | 无人值守初始化时创建的管理员账号。 |
| `admin.password` | `NIBBLE_ADMIN_PASSWORD` | 初始管理员密码，须与账号变量一起设置。 |
| `github.device-client-id` | `NIBBLE_GITHUB_DEVICE_CLIENT_ID` | GitHub OAuth App 的 Device Flow Client ID。 |
| `custom.name` | `OG_CUSTOM_NAME` | 实例名称。 |
| `log-level` | `OG_LOG_LEVEL` | `info` |

Nibble 通过 SeaORM 访问 SQLite、PostgreSQL 和 MySQL。数据库 URL 可用 `postgres://user@host/database` 或 `mysql://user@host/database`。使用 SQLite 时，数据库与 Git 仓库和实例密钥一同保存在数据目录。每个数据目录只运行一个 Nibble 实例。备份请保留同一时点的数据库、Git 仓库和实例密钥，快照期间暂停写入。使用外部数据库时可以协调两个存储位置的快照。

当前数据库结构版本为 2。Nibble 记录已完成的升级，拒绝打开版本更高的数据库。Git 保存文件与版本历史，SeaORM 管理当前权限、元数据和同步状态。[数据与版本设计](docs/design.md)

## 登录和账号安全

启用 OpenID Connect 时，配置发现地址和客户端 ID，将 `external-url` 设为公开访问地址，再到提供商注册回调地址 `<external-url>/oauth/openid-connect/callback`。首次登录遵循实例注册策略。登录时匹配到已配置的管理员组，Nibble 会持久化授予管理员角色。

打开 **设置 → 安全** 启用双重验证，用支持 TOTP 的验证器扫码或手动输入密钥。请保存启用时显示的五个一次性恢复码。重新生成恢复码或关闭双重验证时，需输入新的验证器验证码或恢复码。启用后登录还需完成第二步验证。

删除账号的接口 `DELETE /api/settings/account` 要求已有浏览器登录会话，并在 JSON 的 `confirmation` 字段中填写用户名。删除将撤销本地凭据，并把该账号拥有的片段从库中移除。Nibble 会保护实例中最后一个管理员账号。

## GitHub Gist 同步

创建 [GitHub OAuth App](https://github.com/settings/developers)，启用 Device Flow，并配置它的 Client ID。在 Nibble 打开 **设置 → GitHub**，发起连接，在 GitHub 页面确认界面显示的设备代码。GitHub 通过 `gist` 权限授予 Gist 访问。

可以手动点击 **从 GitHub 拉取**，也可以在设置中开启定时拉取。要发布本地片段，打开片段并选择推送到 GitHub。本地和远程在上次同步后均有修改时，Nibble 会报告冲突。

## 从源码构建

需要 Rust 1.89 或更高版本、Node.js 24、npm 和 Git 2.28 或更高版本。

```sh
npm --prefix web ci
npm --prefix web run build
cargo run -- --config docker/config.yml
```

`cargo build --locked --release -p nibble` 会将 `web/dist` 内置到发行二进制中。可用 `docker build -t nibble .` 在本地构建镜像，再运行 `scripts/test-container.sh nibble`。标签工作流会核对 Cargo 版本、发布 linux/amd64 和 linux/arm64 镜像，并将六个二进制包与 `SHA256SUMS` 附到对应的 GitHub Release。

## 懒猫微服

amd64 包的 ID 为 `community.lazycat.app.nibble`。打开应用后使用当前微服账号登录。需要支持 browser 和 request inject 的 LazyCat OS 1.5 或更高版本。安装时填写可选的 GitHub OAuth Client ID 即可启用 Gist 同步。需要使用内置 Git SSH 或分享无需微服账号的公开链接时，请使用独立部署。

### 发布交接

1. GitHub Release 和镜像就绪后，将 GHCR 包设为公开，确认未登录也能读取版本标签。验证工作流会检查镜像对应的 Git 提交和两种 Linux 架构。首次双商店发布固定使用 `v0.1.0`。
2. 在仓库根目录运行 `bash scripts/prepare-lazycat.sh` 和 `lzc-cli project build -o /tmp/nibble-v0.1.0.lpk`。在可访问公开 GHCR 镜像的 amd64 微服安装测试包，确认网关登录、重启后的数据持久化，以及片段编辑器从本机和网盘选文件的流程。分别下载单文件与片段 ZIP，保存到本机和有写权限的共享网盘目录，确认共享目录写入经过 `/__lazycat_file_bridge/` 并携带选择器提供的 `Owner` 请求头。用这个版本复核上架截图。[懒猫文件选择器文档](https://developer.lazycat.cloud/lazycat-file-picker-auto-intercept)
3. 在 `main` 手动运行 `lazycat.yml`，填写 `release-tag=v0.1.0`。`dry-run` 默认开启，可先检查发布计划。完成设备验证后，勾选 `device-verified` 并关闭 `dry-run`，工作流才会复制镜像到 `registry.lazycat.cloud`、验证 `community.lazycat.app.nibble-v0.1.0.lpk` 并将同一个包提交到官方商店和喵喵商店。官方商店需要审核。
4. 后续发布时，同时更新 LazyCat 工作流允许的标签和 `.github/lazycat-action.yml` 中的镜像过滤规则，再用该标签重新完成设备验证。

| GitHub Actions Secret | 用途 |
| --- | --- |
| `LZC_API_TOKEN` | LazyCat 开发者 PAT，用于复制镜像和提交官方商店。 |
| `APPSTORE_URL` | 喵喵商店地址。 |
| `APPSTORE_TOKEN` | 喵喵商店发布凭据。 |
| `LZC_API_HOST` | 可选，覆盖 LazyCat 开发者 API 主机名。 |
| `APP_ID` | 可选，指定喵喵应用 ID。缺省时按包 ID 匹配。 |
| `PRIVATE_STORE_GROUP_CODES` | 可选，指定喵喵商店访问分组。 |

## 许可证

Nibble 使用 [Apache 2.0](LICENSE) 许可证。功能契约和部署方式参考 [OpenGist](https://github.com/thomiceli/opengist)。
