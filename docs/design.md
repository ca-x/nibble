# Nibble 的设计契约

Nibble 是可自托管的 Git snippet 工作台。用户通过浏览器或标准 Git 命令编辑代码，通过版本历史找回旧内容，并可以连接 GitHub Gist。OpenGist 提供行为参考，GitHub 提供信息层级参考，Apple HIG 提供导航、可读性和触控反馈原则。

## 术语和界面

| 术语 | 在 Nibble 中的含义 | 可写进验收标准的要求 |
| --- | --- | --- |
| [Bare repository](https://git-scm.com/docs/gitglossary) | 每个片段对应一个不带工作树的 Git 仓库。 | Web 保存和 Git push 进入同一条版本历史。 |
| [原子 ref 更新](https://git-scm.com/docs/git-update-ref) | 只有分支仍指向旧提交时，Git 才更新 ref。 | 并发保存产生一次成功和一次明确的冲突。 |
| [设备授权](https://www.rfc-editor.org/rfc/rfc8628) | 用户在 GitHub 确认设备码，服务端按间隔换取 token。 | 处理过期、拒绝和 `slow_down`，并将 token 加密保存在服务端。 |
| [物化视图](https://learn.microsoft.com/en-us/azure/architecture/patterns/materialized-view) | 文件计数、预览和搜索文本从同一个 Git 提交计算。 | 从原 Git 提交重建投影，逐个片段核对结果。 |
| [Transactional outbox](https://microservices.io/patterns/data/transactional-outbox.html) | 这是跨边界操作的参考模式。Nibble 在元数据行上先保存写入意图。 | 进程在 Git 更新和数据库确认之间中断时，重启能继续确认这一笔写入。 |
| [Smart HTTP](https://git-scm.com/docs/git-http-backend) | Git 客户端协商和传输 pack，服务端先检查片段权限。 | 验证公开 clone、持凭据 push 和私有文件权限。 |
| [Split view](https://developer.apple.com/design/human-interface-guidelines/split-views) | 大屏保留导航和内容并排，小屏为当前内容腾出完整宽度。 | 390 px 宽度下可找回导航，代码区域可单独滚动。 |
| [系统配色偏好](https://developer.mozilla.org/en-US/docs/Web/CSS/@media/prefers-color-scheme) | 默认跟随浏览器和系统设置，用户可以覆盖为浅色或暗色。 | 首屏和原生表单控件采用相同主题，切换后保留选项。 |

借鉴数据库的变更日志，Git 提交只保证片段文件的历史。账户与分享权限一直以数据库中的现有策略为准。借鉴外部交易系统的待确认结果，远端创建请求超时会保留本地回执。GitHub Gist API 提供创建接口，调用方没有可传入的幂等键。借鉴桌面的分栏导航，界面在窄屏保持同样的操作和可直接打开的 URL，交互遵循浏览器键盘、滚动和返回约定。

SeaORM 管理账号、分享策略和同步记录，bare Git 仓库保留文件版本。GitHub Gist 插件支持设备授权、手动操作、定时拉取、定时推送和定时双向同步。

## 数据与版本

设计遵循 DDIA 第二版的事务、结果未知、衍生数据和删除原则。仓库根目录与 SeaORM 数据库组成单实例数据集。每个数据目录由一个 Nibble 服务持有锁，宿主 OpenSSH 模式通过同一 Git 仓库锁与 ref 前置条件协调。暂未定义生产 RPO、RTO 或吞吐目标，部署前应在实际存储上演练恢复。

| 数据 | 权威来源 | 恢复方式 |
| --- | --- | --- |
| 文件字节、提交历史 | bare Git 仓库 | 用受保护的 Git 对象和 ref 恢复。 |
| 账户、权限、标题、描述、归档、评论、星标 | SeaORM 主库 | 数据库备份恢复，并保留已确认的删除记录。 |
| 文件计数、首文件预览、搜索文本 | 数据库中记录的 Git revision | 由 Git 文件重算。Git 传输推进分支后会补做投影。 |
| 发布状态 | 数据库中已发布的 `revision` 和单调推进的 `version` | `revision` 是精确的 Git 提交，`version` 也覆盖只有元数据变化的更新。 |
| Git 规范名称与旧别名 | SeaORM 的 `git_names` 按 `(owner_id, git_name)` 约束唯一性 | 从随数据库备份保存的映射恢复。别名指向稳定的 Gist ID，Web 访问先校验当前可见性。 |
| 用户名与邀请 | `account_names` 保留历史用户名，`invitations` 存储可兑换状态 | 用户名及资料在同一事务更新。邀请的兑换与账户创建同一事务提交。删除邀请或成功兑换由数据库决定先后。 |
| 已连接的 GitHub 账户与同步基线 | SeaORM 中的连接、链接和推送记录 | 以本地用户、GitHub 用户和 Gist ID 标识同步。两端从上次基线独立变化时报告冲突。 |
| 插件安装与启用状态 | `github_settings` 的实例记录 | 启动时按持久设置挂载 Rutis 插件，卸载时停止定时任务。部署配置提供的 Client ID 优先。 |
| 数据库结构 | `nibble_schema_versions` | 启动记录已完成的 schema 版本，旧程序拒绝打开更高版本的数据库。 |

Schema 5 建立 Passkey 凭据与短期挑战表。TOTP 和 Passkey 共用第一步登录凭据时，数据库按账户、摘要、过期时间和认证器代次条件消费。凭据消费、认证因子状态更新和新会话在同一事务提交。提交失败时可重试挑战，成功提交后重复请求不能再签发会话。

Schema 6 给评论增加可空的 `updated_at`。存量行读取时以 `created_at` 作为显示值，保留旧评论正文和创建时间。原生和兼容接口共用评论条件更新，正文与编辑时间原子提交。两个实例基于同一旧版本编辑时只有一个能成功。启动重跑能够识别已经落库但尚未记录 schema 版本的列变更。

Schema 7 以稳定账号 ID 回填现有用户名，并预留历史用户名。Schema 8 增加 GitHub 插件的实例配置和连接级推送选项。已有连接的定时拉取设置会保留，新推送选项默认关闭。已有部署 Client ID 在未设置安装记录时继续启用插件。安装目录的插件版本来自原生插件描述，与宿主程序和数据库结构版本独立维护。

Web 编辑先保存意图，再提交 Git，最后在数据库中确认新版本并清空意图。新建时，自定义路径和初始写入意图在同一数据库事务保存，直到首提交发布后才可通过路径访问。Git ref 变化会和预期父提交比较。进程在任一边界中断时，恢复按已记录的基线和内容对账。片段被删除后，服务先记录墓碑并清理可见的元数据，再删除仓库。同一远端映射可阻止随后重新拉取已删除片段。

原生 push 使用请求专属的选项记录和 Git 回执。推送确认后，应用以预收时的元数据版本为条件，将选项和规范名称写入同一个数据库事务。数据库提交后才移除回执。遇到同版本的 Web 待写时保留回执。Web 冲突清除待写后，先回放该仓库的回执，再更新内容投影。服务启动和 `admin reconcile` 都在 Gist 对账之前和之后检查回执。别名和权限从主库读取，有会话相关的重定向使用 `private, no-store`。

GitHub 拉取从第一页开始，每个远端 Gist 单独对账，使用稳定的导入 ID。定时推送只更新当前连接已关联的公开或链接可见片段。推送新 Gist 需要手动触发，流程先写入本地操作记录，GitHub 确认后在同一数据库事务中写入链接并清除操作。请求结果未知时保留记录，重复点击不会另建一个 Gist。更新已关联 Gist 前重新读取远端快照。GitHub 的 REST 更新接口没有提供用于此处的原子条件更新保证，因此 GitHub 端的并发编辑仍可能发生在读取和提交之间。同步保留远端删除后对应的本地片段。

备份应在暂停写入时同时保存数据库、`repos/`、实例密钥和 SSH host key。恢复后先检查样本 Git 提交、片段权限、删片墓碑和同步基线，再接入流量。测试覆盖 Git 已接受但数据库尚未确认时的重启，以及两次修改竞争同一父提交。真实数据库和底层磁盘的恢复时间需要部署方用实际备份验证。

参考 [DDIA 第二版工程指南](https://github.com/czyt/tinyskills/tree/main/skills/ddia-guideline)。
