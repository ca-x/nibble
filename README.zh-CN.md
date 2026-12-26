# Nibble

<img src="icon.png" alt="Nibble 图标" width="72">

[English](README.md)

Nibble 是自托管的 Git 代码片段库。可以在浏览器或 Git 客户端编辑片段、查看历史，还可以连接 GitHub 导入或发布 Gist。

新片段默认打开 `snippet.md`，可以直接编写和预览 Markdown。修改文件扩展名即可切换编辑器语言。阅读区支持源代码和 Markdown 代码块高亮。

设置中可以切换简体中文和英文，以及跟随系统、浅色和暗色外观。

历史面板可以打开指定 Git 提交并下载该版本的二进制文件。包含二进制文件的片段可以克隆到本地，通过 Git 编辑。

桌面端悬停或按 ↑、↓ 预览片段，按 Enter 打开。按 Ctrl+K（Mac 上为 ⌘K）在当前筛选范围内搜索。只有预览包含完整文件时才显示复制按钮。

<p>
  <img src="docs/screenshots/desktop-library-v0.3.12.png" alt="桌面端片段库" width="720">
  <img src="docs/screenshots/mobile-library-v0.3.12.png" alt="移动端片段库" width="216">
</p>

[桌面编辑器](docs/screenshots/desktop-editor.png) · [桌面端设置](docs/screenshots/desktop-settings.png) · [移动端片段](docs/screenshots/mobile-gist.png) · [移动端设置](docs/screenshots/mobile-settings.png)

上方片段库截图来自 `v0.3.12`，其余链接保留 `v0.1.0` 的截图。

## 用 Docker 运行

从 GitHub Container Registry 拉取并运行 `v0.3.12` 镜像。

```sh
docker run -d --name nibble \
  --restart unless-stopped \
  -p 6157:6157 -p 2222:2222 \
  -v "$HOME/.nibble:/opengist" \
  ghcr.io/ca-x/nibble:v0.3.12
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
| `oidc.username-claim` | `NIBBLE_OIDC_USERNAME_CLAIM` | 可选。用于建议本地用户名的 claim，缺省读取 `preferred_username`。 |
| `oidc.display-name-claim` | `NIBBLE_OIDC_DISPLAY_NAME_CLAIM` | 可选。用于首次注册的显示名 claim，缺省依次读取 `name`、`nickname` 和用户名。 |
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
| `gitlab.base-url` | `NIBBLE_GITLAB_BASE_URL` | GitLab Snippets 插件使用的 HTTPS 根地址，默认 `https://gitlab.com`。 |
| `custom.name` | `OG_CUSTOM_NAME` | 默认站点名称。管理员可在「设置 → 实例管理 → 站点品牌」修改显示名称和上传 Logo。 |
| `log-level` | `OG_LOG_LEVEL` | `info` |

Nibble 通过 SeaORM 访问 SQLite、PostgreSQL 和 MySQL。数据库 URL 可用 `postgres://user@host/database` 或 `mysql://user@host/database`。使用 SQLite 时，数据库与 Git 仓库和实例密钥一同保存在数据目录。每个数据目录只运行一个 Nibble 实例。备份请保留同一时点的数据库、Git 仓库和实例密钥，快照期间暂停写入。使用外部数据库时可以协调两个存储位置的快照。

当前数据库结构版本为 12。Nibble 记录已完成的升级，拒绝打开版本更高的数据库。Git 保存文件与版本历史，SeaORM 管理当前权限、元数据和同步状态。[数据与版本设计](docs/design.md)

片段所有者可在操作菜单里关闭修订历史。关闭期间，Nibble 提供当前版本，旧版本及对应的分享链接暂停访问。获授权的 Git 克隆仍保留完整历史，这时创建的派生从当前版本开始。

## 语义搜索

关键词搜索开箱可用。管理员在 **设置 → 实例管理 → 语义搜索** 选择后端：由 Nibble 下载并在 CPU 上运行的内置模型、外部 Ollama 实例，或共用的 AI 服务商。内置模型为 `minilm`（Multilingual MiniLM-L12-v2）和 `qwen3`（Qwen3-Embedding-0.6B），每个文件都固定到具体修订版本，并在可用前按大小和 SHA-256 校验。下载来源可选 Hugging Face 或 ModelScope，默认主机不可达时用 `NIBBLE_HF_ENDPOINT` 或 `NIBBLE_MODELSCOPE_ENDPOINT` 指向镜像。

AI 服务商本身在 **设置 → 实例管理 → AI** 配置，与助手共用。请在此选择或输入对话模型以启用助手。API 密钥用实例密钥封存。选择服务商后端时，语义搜索使用「语义搜索」中填写的嵌入模型，搜索文本会离开本实例。

要接入可信的 Ollama 实例，可配置以下 YAML 或对应的 `NIBBLE_SEARCH_OLLAMA_URL`、`NIBBLE_SEARCH_EMBEDDING_MODEL` 和 `NIBBLE_SEARCH_EMBEDDING_VERSION` 环境变量。配置文件中的搜索设置优先于管理页面。

```yaml
search:
  ollama-url: http://127.0.0.1:11434
  embedding-model: bge-m3
  embedding-version: "1"
```

`embedding-version` 由管理员维护。更换权重时更新它并重启 Nibble。可用 `search.min-similarity` 或 `NIBBLE_SEARCH_MIN_SIMILARITY` 调整模型的最低余弦相似度，默认 `0.35`。首次搜索触发后台索引，构建期间或服务不可用时仍可按关键词搜索。搜索词和索引文本会发给该服务。只有通过 `search.embed-private: true` 或 `NIBBLE_SEARCH_EMBED_PRIVATE=true` 显式启用后，私有与不公开片段才参与所有者的语义搜索。 [设计与范围](docs/design.md#片段搜索与定位)

## MCP 服务

在 **设置 → 插件 → 安装插件** 安装并启用 **MCP 服务**，Nibble 会在 `/mcp` 以 Streamable HTTP 提供 Model Context Protocol。客户端使用带 `read` 权限的 Nibble 访问令牌认证，只有写入权限的令牌无法通过它读取片段。提供的工具为 `search_snippets`、`get_snippet` 和 `list_topics`。每次工具调用限时 30 秒，且只能看到令牌所有者有权读取的内容。

## 登录和账号安全

启用 OpenID Connect 时，配置发现地址和客户端 ID，将 `external-url` 设为公开访问地址，再到提供商注册回调地址 `<external-url>/oauth/openid-connect/callback`。首次登录遵循实例注册策略。登录时匹配到已配置的管理员组，Nibble 会持久化授予管理员角色。

浏览器登录请求 `openid profile email`，并按配置请求权限组 scope。配置的映射缺失、为空或用户名无效时，继续读取标准字段。UserInfo 未授权（401 或 403）或不存在（404）时，使用已验证的 ID Token。首次注册仍可手动填写用户名。账号绑定基于 `iss` 和 `sub`，已注册用户的本地资料保留其设置。

打开 **设置 → 安全** 启用双重验证，用支持 TOTP 的验证器扫码或手动输入密钥。请保存启用时显示的五个一次性恢复码。重新生成恢复码或关闭双重验证时，需输入新的验证器验证码或恢复码。启用后登录还需完成第二步验证。

删除账号的接口 `DELETE /api/settings/account` 要求已有浏览器登录会话，并在 JSON 的 `confirmation` 字段中填写用户名。删除将撤销本地凭据，并把该账号拥有的片段从库中移除。Nibble 会保护实例中最后一个管理员账号。

## GitHub Gist 同步

创建 GitHub OAuth App 并启用 Device Flow。在 **设置 → 插件 → 安装插件** 的「同步」分类安装 **GitHub Gist**，再到「管理」填写 Client ID、启用插件并保存。也可通过部署配置提供 Client ID。启用后，在 **GitHub Gist** 标签发起连接并到 GitHub 确认设备码。连接使用 `gist` 权限。 [GitHub OAuth App](https://github.com/settings/developers)

可选择仅手动、定时拉取、定时推送和定时双向同步。定时推送只更新已关联的公开或链接可见片段。首次发布请在片段的操作菜单中选择推送到 GitHub。两边在上次同步后都有修改时，Nibble 会报告冲突。

## GitLab Snippets 同步

管理员在 **设置 → 插件** 安装并启用 **GitLab Snippets**。用户用带 `api` 权限的 GitLab 个人访问令牌连接。接入自托管 GitLab 时，部署方先设置 `gitlab.base-url`。插件支持手动同步、定时拉取、定时推送和定时双向同步。

插件导入个人片段，每个片段最多同步 10 个文本文件。在公开或链接可见片段的操作菜单中发起首次推送。链接可见片段在 GitLab 上设为私密。定时推送只更新已关联的片段。若 GitLab 未确认创建结果，可在片段操作菜单里输入远端片段 ID 恢复关联。

## 分享私密片段

在私密片段的操作菜单里选择「创建分享链接」，可设置有效期和访问密码。收件人打开链接后看到创建分享时的固定版本。在「设置 → 分享链接」可以再次复制链接、修改有效期或密码，以及撤销分享。

## 从源码构建

需要 Rust 1.97.1 或更高版本、Node.js 24、npm 和 Git 2.28 或更高版本。

```sh
npm --prefix web ci
npm --prefix web run build
cargo run -- --config docker/config.yml
```

`cargo build --locked --release -p nibble` 会将 `web/dist` 内置到发行二进制中。可用 `docker build -t nibble .` 在本地构建镜像，再运行 `scripts/test-container.sh nibble`。标签工作流会核对 Cargo 版本、发布 linux/amd64 和 linux/arm64 镜像，并将六个二进制包与 `SHA256SUMS` 附到对应的 GitHub Release。


## 许可证

Nibble 使用 [Apache 2.0](LICENSE) 许可证。功能契约和部署方式参考 [OpenGist](https://github.com/thomiceli/opengist)。
