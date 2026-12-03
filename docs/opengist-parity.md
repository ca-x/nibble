# OpenGist 功能差异与移植清单

参考版本为本地 `/home/czyt/code/ref/opengist` 的 `272e300`。以该提交的路由、配置、模板和测试为准。以下跟踪 `v0.2.0` 及之后的兼容开发。已验证的共同功能及保留的差异见 [PORTING.md](../PORTING.md)。

| 范围 | 当前缺口 | OpenGist 证据 |
| --- | --- | --- |
| 登录与双重验证 | 已有 Passkey 注册、无密码登录、第二因素验证和删除，LDAP bind 登录及首次创建账号，以及 TOTP、恢复码和 OAuth/OIDC 登录。LDAP 已用真实 OpenLDAP 验证。 | `internal/web/handlers/auth/webauthn.go`、`mfa.go`、`internal/config/config.go` |
| 账户与邀请 | 本地注册及 OAuth/OIDC 首次注册支持限次、限时、可撤销的邀请。OAuth/OIDC 首次注册确认用户名，已有绑定的用户可直接登录。待确认注册保存在服务进程内，重启后需重新认证。REST 支持修改用户名和邮箱，旧用户名仍解析原账户和 Git 仓库。主动绑定和解绑 OAuth、Web 设置页的改名入口、头像管理与 Gravatar 仍待补齐。 | `internal/web/handlers/auth/oauth.go`、`settings/account.go`、`settings/avatar.go`、`admin/admin.go` |
| 实例访问策略 | 已有允许注册和要求登录。缺关闭账号登录表单、匿名可打开单个公开或不公开列出的片段但不能浏览发现页，以及禁用 Gravatar。 | `docs/configuration/admin-panel.md`、`internal/web/middleware/` |
| 浏览及搜索 | 已有自己的、公开的、已收藏和派生的片段列表，以及用户过滤和文字查询。发现页提供用户与话题目录及计数、按用户浏览公开活动、全站收藏与派生活动，以及片段的收藏者和派生列表。搜索仍扫描每片段最多 48 KiB 的投影，缺完整索引、搜索模式和外部 Meilisearch 配置。 | `internal/web/server/handler.go`、`internal/index/`、`docs/configuration/cheat-sheet.md` |
| 文件、修订与嵌入 | 已有 Markdown、CSV、代码高亮、Raw、ZIP、Mermaid 及只读 Jupyter Notebook。修订历史可打开差异和任意快照，评论有直达链接，iframe 及 `/<owner>/<gist>.js` 支持按文件嵌入和主题选择。命名链接可打开修订列表、快照及评论，旧别名仍有效。Markdown 单行任务标记可通过现有 Gist 编辑接口写回。旧版快照、嵌入和跨行标记保持只读。OpenGist 独立 `/checkbox` 写入端点、上传暂存与撤销接口待补齐。修订差异按需加载 Git 补丁，最多 80 KiB。OpenGist 在修订列表内显示逐文件差异和增删统计。 | `internal/render/`、`templates/pages/gist.html`、`internal/web/handlers/gist/revisions.go`、`docs/usage/embed.md` |
| 原生 Git | 已接入命名初始化、历史别名、六项 push options 和 `/init` 的一次性跳转。原生 Git 测试覆盖 Smart HTTP 推送、Dumb HTTP 松散对象与 pack 克隆、可见性和命名冲突。完整错误响应、初次推送后的远端提示和 Dumb HTTP 部分可选资源仍有差异。 | `docs/usage/init-via-git.md`、`docs/usage/git-push-options.md`、`internal/web/handlers/git/` |
| REST 与客户端兼容 | `/api/v1` 提供 OpenGist REST 用户及 Gist 路由，包括当前账户更新。`/api/user`、`/api/users/{username}` 系列和 `/api/gists/{uuid}/{sha}` 也支持原始路径。与 Nibble 原生接口重叠的操作使用 `/api/v1` 获取兼容响应。列表按 OpenGist 的包含式 UTC 秒 `since` 筛选，在数据库分页，用户收藏只列出公开项和自己可见的非公开项。OpenAPI 和片段 JSON 可用，提交列表从已发布修订遍历并报告文件与行数变更。数字用户和评论 ID、头像与 `gh` 的其他命令仍待对齐。 | `internal/web/server/router.go`、`internal/web/handlers/api/v1/`、`internal/web/handlers/api/openapi.yaml`、`docs/usage/gist-json.md` |
| 设置与运维 | 已有基本设置、管理片段和用户、仓库对账、基础指标。缺独立的全库 Git GC、按权威来源同步、预览和语言重建、过期清理、宿主 SSH key 同步、管理统计和完整指标。另需核对 `admin` CLI 子命令、日志输出、Unix socket、`OG_*` 别名、自定义 Logo/Favicon/静态链接和用户代码样式。 | `internal/web/handlers/admin/actions.go`、`internal/cli/admin.go`、`internal/config/config.go`、`docs/configuration/metrics.md` |
| 安装与迁移 | Docker 和原生二进制已有，缺 Kubernetes/Helm；OpenGist 的用户、Token、权限、Git refs、收藏和评论还不能导入。老地址与短 ID 需要迁移映射。 | `docs/installation/kubernetes.md`、`internal/db/`、`internal/git/config.go` |

## 实现顺序

1. 补齐账户身份管理、文件操作、Git 协议和 REST 剩余契约，复用现有权限判断。
2. 补齐管理员批处理和部署配置。在已有数据、稳定标识和迁移范围核对后实现隔离导入及全文索引。GitHub 同步继续按单独的对账契约验收。
3. 功能对齐验收通过后复核前后端并重构，前端沿用 Kumo。完成回归后，从验收提交构建二进制和 OCI 镜像，再验证发布产物。

## 数据、缓存与事务

- **邀请和注册。** SeaORM 主库是邀请可用状态和账户的权威。用户名唯一，由同一事务验证邀请有效期、条件扣减剩余次数并新增账户。并发兑换最后一次时只允许一个成功，注册冲突或数据库回滚不消耗名额。注册策略和撤销状态每次以主库的已提交值判断。OAuth 回调在完成外部验证后开启本地事务，网络请求在事务外执行。
- **账户改名。** Schema 7 回填用户名到稳定账户 ID 的映射，并用同一事务提交名称预留和账户变更。现用名及历史名共享唯一约束。密码登录使用现用名，Web 和 Git 路径解析历史名后仍按账户 ID 校验原有权限。删除账户时清理名称映射。
- **登录和权限。** 用户、凭据、管理员角色、分享策略、邀请和会话授权从主库读取。不得用可能过期的应用缓存授权。短期 WebAuthn challenge 必须绑定操作和会话，记录过期时间，原子消费并检查重放。LDAP 对接依靠稳定的外部身份标识，本地账号映射设置唯一约束。
- **Git 及 REST。** Git 对象和有效 ref 是内容权威，SeaORM 是权限及发布版本权威。保留已有的先写意图、Git ref 比较并更新、确认数据库和重启对账。收到重复提交、超时或跨进程竞争时，核对同一预期 ref 和写入意图后再回应。禁止仅根据客户端报告成功推进投影。
- **Git 命名与选项恢复。** Schema 4 新增 `git_names`，以 `(owner_id, git_name)` 为主键，关联稳定的 Gist ID。重命名保留旧别名。选项元数据、规范名称和元数据版本在同一数据库事务写入。重放要求 Git 的 post-receive 回执匹配同一次请求的 ref 更新。真实客户端测试发现，Git 的 reference-transaction committed hook 也可能在客户端报告 ref 拒绝时运行。仅有预收意图时保留记录供核对，包括 ref 提交后、写回执前中断的情形。遇到同版本 Web 写意图时推迟回放，冲突清除后在推进内容投影前重试。启动和 `admin reconcile` 都执行 push options、Gist、push options 对账顺序。
- **缓存和索引。** 可以按 Git commit 和渲染版本缓存纯预览，成功的权限校验发生在查找或返回缓存前。可变元数据缓存需要以已提交版本标识和提交后失效，记录可容忍的新鲜度。全文索引由 Git commit 与数据库版本全量重建，以先写主库、持久化投影工作并按版本更新为基准。旧事件不能覆盖新权限或删除墓碑。
- **迁移与删除。** 先读取固定快照并导入到隔离的数据目录，保留仓库 ref、原始文件字节、业务键和稳定 ID 映射。对账用户授权、片段可见性、仓库历史、收藏、评论和删除状态。发现缺失或重复时保留差异记录，继续使用原写入端。过期内容先依据主库屏蔽访问，再通过可重入的清理删除 Git 数据，并保留足以覆盖恢复窗口的墓碑。

验收至少涵盖 SQLite、PostgreSQL 和 MySQL/MariaDB 的真实迁移和事务语义，包含冲突、回滚、重启、旧索引事件回放及数据库与 Git 之间中断。发布筛选项见 [DDIA 第二版工程指南](https://github.com/czyt/tinyskills/tree/main/skills/ddia-guideline)。
