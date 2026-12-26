import { createContext, useContext, useEffect, useState } from 'react'
import type { ReactNode } from 'react'
import './code-theme.css'

export type Language = 'en' | 'zh'
export type Theme = 'system' | 'light' | 'dark'
export type CodeTheme = 'auto' | 'light' | 'one-dark'

type Preferences = {
  lang: Language
  theme: Theme
  codeTheme: CodeTheme
  indent: '2' | '4' | 'tab'
  lineNumbers: boolean
  sidebarCollapsed: boolean
}

const text = {
  skip: ['Skip to content', '跳到正文'],
  library: ['Library', '片段库'], my: ['My snippets', '我的片段'], recent: ['Recent', '最近更新'],
  public: ['Public', '公开'], unlisted: ['Unlisted', '链接可见'], private: ['Private', '私密'],
  explore: ['Explore', '探索'], directory: ['Directory', '发现目录'], starred: ['Starred', '已收藏'], forked: ['Forks', '派生'],
  stargazers: ['Stargazers', '收藏者'],
  topics: ['Topics', '主题'], allTopics: ['All topics', '所有主题'],
  new: ['New snippet', '新建片段'], home: ['Home', '首页'],
  collapseSidebar: ['Collapse sidebar', '收起侧栏'], expandSidebar: ['Expand sidebar', '展开侧栏'],
  viewForks: ['View forks', '查看派生'], createFork: ['Fork this snippet', '派生此片段'],
  settings: ['Settings', '设置'], search: ['Search snippets…', '搜索代码片段…'], clearSearch: ['Clear search', '清除搜索'],
  sort: ['Sort snippets', '排序'], newest: ['Recently updated', '最近更新'], oldest: ['Oldest updated', '最早更新'], nameSort: ['Title A to Z', '按标题排序'],
  signIn: ['Sign in', '登录'], signOut: ['Sign out', '退出登录'], signUp: ['Create account', '创建账户'],
  username: ['Username', '用户名'], password: ['Password', '密码'],
  signInPrompt: ['Sign in to create and manage your snippets.', '登录后创建和管理你的代码片段。'],
  registerPrompt: ['Create an account to save and share snippets.', '创建账户后即可保存和分享片段。'],
  providerSignIn: ['Sign in with {provider}', '使用 {provider} 登录'],
  completeProviderRegistration: ['Complete registration', '完成注册'],
  confirmProviderProfile: ['Confirm the username and optional email for your Nibble account.', '确认你的 Nibble 用户名和选填邮箱。'],
  providerEmailOptional: ['Email (optional)', '邮箱（选填）'],
  providerSignupUnavailable: ['New accounts cannot be registered through this provider right now.', '暂时无法通过此登录服务创建新账户。'],
  providerSignupExpired: ['Your registration session expired. Start again with your sign-in provider.', '注册会话已过期，请重新通过登录服务开始。'],
  providerSignupConflict: ['Choose another username, or sign in if you already registered with this provider.', '请选择其他用户名。如果你已通过此服务注册，请直接登录。'],
  existingAccount: ['Already have an account?', '已有账户？'],
  missingAccount: ['New here?', '还没有账户？'],
  noSnippets: ['No snippets yet', '暂无片段'], noSearch: ['No snippets found', '未找到片段'],
  noSearchHelp: ['Try a different keyword or clear the topic filter.', '请换一个搜索词，或清除主题筛选。'],
  hybridSearch: ['Keyword and semantic matches', '关键词与语义结果'],
  relevance: ['Relevance', '相关性'],
  searchIndexing: ['Preparing semantic search. Showing keyword matches for now.', '正在准备语义索引，暂时显示关键词结果。'],
  searchUnavailable: ['Semantic search is unavailable. Showing keyword matches.', '语义搜索暂不可用，已显示关键词结果。'],
  searchRefreshing: ['Snippets changed. Refreshing search results…', '片段已更新，正在重新搜索…'],
  noMyHelp: ['Create your first snippet to start a version history.', '创建第一个片段，开始记录版本。'],
  noPublicHelp: ['Public snippets will appear here when someone publishes one.', '有人发布公开片段后，它会出现在这里。'],
  noStarsHelp: ['Snippets you star will appear here.', '你收藏的片段会出现在这里。'],
  noForksHelp: ['Snippets you fork will appear here.', '你派生的片段会出现在这里。'],
  openSnippet: ['Open snippet', '打开片段'], switchPreview: ['Switch preview', '切换预览'],
  startOnly: ['Start of file', '仅显示文件开头'], noExcerpt: ['Open the snippet to inspect its files.', '打开片段查看文件内容。'],
  previous: ['Previous page', '上一页'], next: ['Next page', '下一页'],
  back: ['Back to snippets', '返回片段列表'], loading: ['Loading…', '正在加载…'], retry: ['Try again', '重试'],
  error: ['Something went wrong. Please try again.', '操作失败，请重试。'],
  unauthorized: ['Sign in to continue.', '请先登录。'],
  forbidden: ['You don’t have permission to do this.', '你没有执行此操作的权限。'],
  notFound: ['This item is unavailable.', '此内容不可用。'],
  requestConflict: ['This item changed since you opened it. Reload before making another edit.', '此内容已被更新。请重新加载后再编辑。'],
  edit: ['Edit', '编辑'], delete: ['Delete', '删除'], remove: ['Remove', '移除'], save: ['Save changes', '保存修改'], saved: ['Changes saved.', '已保存修改。'], cancel: ['Cancel', '取消'],
  star: ['Star', '收藏'], unstar: ['Unstar', '取消收藏'], fork: ['Fork', '派生'],
  more: ['More actions', '更多操作'], clone: ['Clone with HTTPS', '通过 HTTPS 克隆'], cloneSsh: ['Clone with SSH', '通过 SSH 克隆'], share: ['Copy link', '复制链接'], copyEmbed: ['Copy embed code', '复制嵌入代码'],
  sharedSnippet: ['Shared snippet', '分享的片段'], shareLinks: ['Share links', '分享链接'],
  shareCreate: ['Create share link', '创建分享链接'], shareCreated: ['Share link created', '分享链接已创建'],
  shareCreateHelp: ['Anyone with the link can read this revision without signing in.', '持有链接的人无需登录即可查看此修订。'],
  shareManageHelp: ['Manage links to snapshots of your private snippets.', '管理指向私密片段快照的链接。'],
  shareNoLinks: ['No share links', '暂无分享链接'], shareRevision: ['Revision', '修订'],
  shareLink: ['Share URL', '分享地址'], shareReveal: ['Show URL', '显示链接'], shareCopy: ['Copy URL', '复制链接'],
  shareEdit: ['Edit share link', '编辑分享链接'], shareActive: ['Active', '有效'], shareExpired: ['Expired', '已过期'],
  shareInactive: ['Unavailable', '不可用'], shareExpiryHelp: ['Leave empty for no link expiration. Times are in your local time zone.', '留空则链接不单独过期。时间使用你的本地时区。'],
  sharePassword: ['Share password', '分享密码'],
  shareProtected: ['Password protected', '密码保护'], shareKeepPassword: ['Keep current password', '保留当前密码'], shareNoPassword: ['No password', '无密码'],
  shareClearPassword: ['Remove password', '移除密码'], shareSetPassword: ['Set a new password', '设置新密码'],
  sharePasswordLength: ['Use 8 to 1,024 UTF-8 bytes for the password.', '密码长度须为 8 到 1,024 个 UTF-8 字节。'],
  shareUnlock: ['Open snippet', '打开片段'], shareUnlockHelp: ['Enter the password provided with the link.', '请输入链接分享者提供的密码。'],
  shareUnavailable: ['This share link is unavailable.', '此分享链接不可用。'], shareIncorrect: ['The password is incorrect.', '密码错误。'],
  shareRateLimited: ['Too many attempts. Try again shortly.', '尝试次数过多，请稍后重试。'],
  shareBinaryUnavailable: ['Binary file preview is unavailable for this link.', '此链接无法预览二进制文件。'],
  shareRevoke: ['Revoke link', '撤销链接'], shareRevokeQuestion: ['Revoke this share link?', '撤销此分享链接？'],
  shareRevokeHelp: ['Anyone using this link will lose access to the snapshot.', '通过此链接访问快照的权限将被撤销。'],
  shareRevoked: ['Share link revoked.', '分享链接已撤销。'], shareConflict: ['This link changed. Reload its settings and review your edits.', '此链接已被更新。请重新加载设置并核对改动。'],
  shareReload: ['Reload settings', '重新加载设置'], shareClose: ['Close', '关闭'],
  embedSnippet: ['Embed snippet', '嵌入片段'], embedAllFiles: ['All files', '全部文件'],
  embedTheme: ['Embed theme', '嵌入主题'], embedCode: ['Embed code', '嵌入代码'],
  download: ['Download ZIP', '下载 ZIP'], raw: ['Raw', '原始文件'], copy: ['Copy', '复制'], copied: ['Copied.', '已复制。'],
  archived: ['Archived', '已归档'], archive: ['Archive snippet', '归档片段'], unarchive: ['Unarchive snippet', '取消归档'],
  archiveQuestion: ['Archive this snippet?', '归档此片段？'], archiveHelp: ['The snippet remains readable. Unarchive it to edit its files.', '归档后仍可查看。取消归档后可以编辑文件。'],
  deleteQuestion: ['Delete this snippet?', '删除此片段？'], deleteHelp: ['Its files and revision history will be removed from Nibble.', 'Nibble 将删除其文件和修订历史。'],
  files: ['Files', '文件'], history: ['Revisions', '修订历史'], discussion: ['Discussion', '讨论'],
  disableHistory: ['Turn off revision history', '关闭修订历史'], enableHistory: ['Turn on revision history', '开启修订历史'],
  disableHistoryQuestion: ['Turn off revision history?', '关闭此片段的修订历史？'],
  disableHistoryHelp: ['Older versions and their share links become unavailable in Nibble. Authorized Git clones still include the full history. You can turn history back on anytime.', '关闭后，旧版本及其分享链接在 Nibble 中暂停访问。获授权的 Git 克隆仍包含完整历史，开关可随时重新开启。'],
  historyIsOff: ['Revision history is off. Showing the current version.', '修订历史已关闭，正在显示当前版本。'],
  historyEnabled: ['Revision history is on.', '修订历史已开启。'], historyDisabled: ['Revision history is off.', '修订历史已关闭。'],
  viewedRevision: ['Viewing revision', '正在查看修订'], currentRevision: ['Back to latest', '返回最新版本'],
  viewDiff: ['View diff', '查看差异'], viewSnapshot: ['View snapshot', '查看快照'],
  revisionDiff: ['Revision diff', '修订差异'], backToRevisions: ['Back to revisions', '返回修订历史'],
  emptyDiff: ['This revision has no file changes.', '此修订没有文件变更。'],
  truncatedDiff: ['This diff was truncated because it is too large.', '差异内容过长，已截断。'],
  noRevisions: ['No revisions found.', '未找到修订记录。'], noComments: ['No comments yet.', '暂无评论。'],
  commentLink: ['Link to comment', '评论直达链接'], commentUnavailable: ['This comment is unavailable.', '此评论不可用。'],
  comment: ['Comment', '评论'], writeComment: ['Write a comment', '撰写评论'], postComment: ['Post comment', '发表评论'],
  editComment: ['Edit comment', '编辑评论'], deleteComment: ['Delete comment', '删除评论'], deletedComment: ['The comment will be removed from this discussion.', '这条评论将从讨论中移除。'],
  code: ['Code', '代码'], preview: ['Preview', '预览'], emptyFile: ['Empty file', '空文件'],
  markdownTask: ['Task', '任务'],
  title: ['Title', '标题'], description: ['Description', '描述'], optional: ['Optional', '选填'],
  titlePlaceholder: ['Name this snippet', '为片段命名'], descriptionPlaceholder: ['What is this snippet for?', '这个片段有什么用途？'],
  topicHelp: ['Press Enter to add a topic.', '输入主题后按回车添加。'], topicPlaceholder: ['e.g. rust', '例如 rust'],
  removeTopic: ['Remove topic', '移除主题'], topicLimit: ['Add up to 20 topics.', '最多可添加 20 个主题。'],
  topicFormat: ['Use letters, numbers, hyphens or underscores, up to 35 bytes per topic.', '主题可包含文字、数字、连字符或下划线，每个最多 35 字节。'],
  visibility: ['Visibility', '可见性'],
  customPath: ['Custom URL path', '自定义 URL 路径'], customPathPlaceholder: ['e.g. quick-sort', '例如 quick-sort'],
  copyNamedLink: ['Copy custom link', '复制自定义链接'],
  filename: ['File name', '文件名'], fileContent: ['File content', '文件内容'], editSnippet: ['Edit snippet', '编辑片段'],
  filenamePlaceholder: ['File name, e.g. main.rs', '文件名，例如 main.rs'],
  indentSpaces: ['Spaces', '空格'], indentWidth: ['Indent width', '缩进宽度'], lineWrapping: ['Line wrapping', '自动换行'], noWrap: ['No wrap', '不自动换行'], softWrap: ['Wrap lines', '自动换行'],
  editorViewport: ['Code editor scroll area', '代码编辑器滚动区域'],
  editorKeyboardHelp: ['Tab indents. Esc then Tab leaves the editor. Use the gutter to fold code.', 'Tab 插入缩进，按 Esc 再按 Tab 离开编辑器。可从左侧折叠代码。'],
  foldLine: ['Fold line', '折叠此行'], unfoldLine: ['Unfold line', '展开此行'],
  foldedCode: ['Folded code', '已折叠的代码'], unfoldCode: ['Unfold', '展开'],
  addFile: ['Add file', '添加文件'], uploadFile: ['Upload files', '上传文件'], removeFile: ['Remove file', '移除文件'],
  fileDrop: ['Drop files here or click to upload', '拖放文件或点击上传'],
  uploadLimit: ['UTF-8 text, up to 2 MiB total', 'UTF-8 文本，总计不超过 2 MiB'],
  tooManyFiles: ['Use up to 100 files.', '最多可添加 100 个文件。'],
  futureExpiry: ['Choose an expiration in the future.', '请选择未来的到期时间。'],
  fileTooLarge: ['Choose text files smaller than 2 MB.', '请选择小于 2 MB 的文本文件。'],
  fileCannotRead: ['Could not read one of the selected text files.', '无法读取所选文本文件。'],
  duplicateFile: ['Each file needs a distinct name.', '每个文件的名称必须不同。'], noNamedFile: ['Give each file a name before saving.', '保存前请为每个文件命名。'],
  commitMessage: ['Revision note', '修订说明'], create: ['Create snippet', '创建片段'], creating: ['Creating…', '正在创建…'],
  createPrivate: ['Create private snippet', '创建私密片段'], createUnlisted: ['Create unlisted snippet', '创建链接可见片段'], createPublic: ['Create public snippet', '创建公开片段'],
  selected: ['Selected', '已选择'],
  expireNever: ['Never', '永不过期'], expireHour: ['1 hour', '1 小时'], expireHours: ['12 hours', '12 小时'], expireDay: ['1 day', '1 天'], expireWeek: ['7 days', '7 天'], expireFifteenDays: ['15 days', '15 天'], expireCustom: ['Custom date and time', '自定义日期和时间'],
  updated: ['Updated', '更新于'], created: ['Created', '创建于'], today: ['Today', '今天'],
  appearance: ['Appearance', '外观'], account: ['Account', '账户'], integrations: ['Integrations', '集成'],
  github: ['GitHub Gist', 'GitHub Gist'], tokens: ['Access tokens', '访问令牌'], profile: ['Profile', '个人资料'], security: ['Security', '安全'],
  interface: ['Interface', '界面'], editor: ['Editor', '编辑器'], display: ['Theme', '主题'],
  displayHelp: ['Choose how Nibble looks on this device.', '选择此设备上 Nibble 的外观。'],
  system: ['System', '跟随系统'], light: ['Light', '浅色'], dark: ['Dark', '深色'],
  language: ['Language', '语言'], langHelp: ['Choose the language for menus and messages.', '选择菜单与消息的语言。'],
  indent: ['Indentation', '缩进'], spaces2: ['2 spaces', '2 个空格'], spaces4: ['4 spaces', '4 个空格'], useTabs: ['Tabs', '制表符'],
  indentHelp: ['Set the indentation inserted inside the code editor.', '设置代码编辑器插入的缩进。'],
  lineNumbers: ['Show line numbers', '显示行号'], lineNumbersHelp: ['Display file line numbers beside the code.', '在代码旁显示文件行号。'],
  codeTheme: ['Code theme', '代码配色'], codeThemeHelp: ['Colors for reading and editing code.', '用于代码阅读和编辑。'],
  codeThemeAuto: ['Follow site appearance', '跟随站点外观'], codeThemeLight: ['CodeMirror Light', 'CodeMirror 浅色'],
  email: ['Email', '邮箱'],
  twoFactor: ['Two-factor authentication', '双重验证'],
  twoFactorHelp: ['Use an authenticator app to generate a code when you sign in.', '登录时使用身份验证器生成验证码。'],
  enableTwoFactor: ['Set up authenticator', '设置身份验证器'],
  disableTwoFactor: ['Turn off two-factor authentication', '关闭双重验证'],
  twoFactorOn: ['Two-factor authentication is on.', '已开启双重验证。'],
  twoFactorOff: ['Two-factor authentication is off.', '尚未开启双重验证。'],
  twoFactorVerify: ['Verify and enable', '验证并开启'],
  twoFactorSignIn: ['Verify sign-in', '验证登录'],
  twoFactorSignInHelp: ['Enter a code from your authenticator or use one of your recovery codes.', '请输入身份验证器中的验证码，或使用恢复码。'],
  twoFactorScan: ['Scan this QR code with your authenticator app or enter the setup key manually.', '在身份验证器中扫描二维码，或手动输入设置密钥。'],
  twoFactorQr: ['Authenticator setup QR code', '身份验证器设置二维码'],
  twoFactorKey: ['Setup key', '设置密钥'],
  authenticatorCode: ['Authentication code', '身份验证码'],
  authenticatorConfirmHelp: ['Enter the six-digit code shown in your authenticator.', '请输入身份验证器显示的六位数字验证码。'],
  recoveryCodes: ['Recovery codes', '恢复码'],
  recoveryHelp: ['Save these codes in a safe place. Each code can be used once to sign in.', '请妥善保存这些恢复码。每个恢复码只能用于登录一次。'],
  recoveryReplace: ['Replace recovery codes', '更换恢复码'],
  recoveryReplaceHelp: ['Replacing the codes invalidates your previous recovery codes.', '更换后，旧的恢复码将失效。'],
  twoFactorDisableHelp: ['This removes your authenticator and its recovery codes.', '此操作将移除身份验证器及其恢复码。'],
  passkeys: ['Passkeys', '通行密钥'],
  passkeySignIn: ['Sign in with a passkey', '使用通行密钥登录'],
  passkeyVerify: ['Verify with a passkey', '使用通行密钥验证'],
  passkeyAdd: ['Add passkey', '添加通行密钥'],
  passkeyName: ['Passkey name', '通行密钥名称'],
  passkeyLastUsed: ['Last used', '上次使用'],
  passkeyRevokeQuestion: ['Revoke this passkey?', '吊销此通行密钥？'],
  passkeyUnavailable: ['Passkeys are unavailable in this browser or on this connection.', '当前浏览器或连接无法使用通行密钥。'],
  passkeyCanceled: ['Passkey verification canceled or timed out. Try again.', '通行密钥验证已取消或超时，请重试。'],
  backToSignIn: ['Back to sign in', '返回登录'],
 currentPassword: ['Current password', '当前密码'], newPassword: ['New password', '新密码'],
  changePassword: ['Change password', '修改密码'], saveProfile: ['Save profile', '保存个人资料'],
  sync: ['Sync', '同步'], githubHelp: ['Import gists here. To publish a public or unlisted snippet, open its More actions menu.', '在这里导入 Gist。可在公开或链接可见片段的「更多操作」菜单中推送到 GitHub。'],
  githubDisabled: ['GitHub device authorization is disabled on this instance.', '此实例未启用 GitHub 设备授权。'],
  connect: ['Connect GitHub', '连接 GitHub'], disconnect: ['Disconnect', '断开连接'], connected: ['Connected', '已连接'],
  disconnected: ['Not connected', '未连接'], authorize: ['Open GitHub', '打开 GitHub'],
  verificationCode: ['Device code', '设备验证码'], deviceHelp: ['Enter this code on GitHub, then return here.', '在 GitHub 中输入此验证码，然后返回这里。'],
  waiting: ['Waiting for GitHub authorization…', '正在等待 GitHub 授权…'], expired: ['This device code expired. Start a new connection.', '设备验证码已过期，请重新连接。'],
  denied: ['GitHub declined the connection.', 'GitHub 拒绝了此连接。'],
  plugins: ['Plugins', '插件'], managePlugins: ['Manage', '管理'], enablePlugin: ['Enable plugin', '启用插件'], formattingPlugins: ['Code formatting', '代码美化'],
  installPlugins: ['Install plugins', '安装插件'], installPlugin: ['Install', '安装'], uninstallPlugin: ['Uninstall', '卸载'],
  githubPluginSummary: ['Import and sync GitHub Gists.', '导入和同步 GitHub Gist。'],
  gitlab: ['GitLab Snippets', 'GitLab Snippets'],
  gitlabPluginSummary: ['Import and sync personal snippets from GitLab.', '导入和同步 GitLab 中的个人片段。'],
  gitlabEnableHelp: ['Show GitLab Snippets settings and allow scheduled sync.', '显示 GitLab Snippets 设置，并允许运行定时同步。'],
  gitlabServer: ['GitLab server', 'GitLab 服务器'],
  gitlabServerHelp: ['The deployment configuration supplies this address.', '此地址由部署配置提供。'],
  gitlabHelp: ['Pull personal snippets here. To export a snippet, open its More actions menu.', '在这里拉取 GitLab 个人片段。要导出片段，请打开该片段的「更多操作」菜单。'],
  gitlabDisabled: ['GitLab Snippets is disabled on this instance.', '此实例尚未启用 GitLab Snippets。'],
  gitlabConnect: ['Connect GitLab', '连接 GitLab'],
  gitlabDisconnectQuestion: ['Disconnect GitLab?', '断开 GitLab 连接？'],
  gitlabDisconnectHelp: ['Scheduled sync stops. Imported snippets stay in Nibble.', '定时同步将停止。已导入的片段会保留在 Nibble。'],
  gitlabToken: ['GitLab personal access token', 'GitLab 个人访问令牌'],
  gitlabTokenHelp: ['Create a personal access token with the api scope on your GitLab server.', '请在 GitLab 服务器上创建具有 api 权限范围的个人访问令牌。'],
  gitlabOpenTokens: ['Open token settings', '打开令牌设置'],
  gitlabRunDirection: ['Run direction', '本次同步方向'],
  gitlabPull: ['Pull from GitLab', '从 GitLab 拉取'],
  gitlabPush: ['Push to GitLab', '推送到 GitLab'],
  gitlabBoth: ['Pull and push', '拉取并推送'],
  gitlabPushQuestion: ['Push this snippet to GitLab?', '将此片段推送到 GitLab？'],
  gitlabPushPublicHelp: ['The current files will be published as a public snippet on your GitLab account.', '当前文件将在你的 GitLab 账户中发布为公开片段。'],
  gitlabPushUnlistedHelp: ['GitLab will store the current files as a private snippet on your account.', 'GitLab 会将当前文件保存为你账户中的私密片段。'],
  gitlabPushed: ['Snippet pushed to GitLab.', '片段已推送到 GitLab。'],
  gitlabRecover: ['Recover GitLab link', '恢复 GitLab 关联'],
  gitlabRecoverHelp: ['Enter the numeric ID of the GitLab snippet from the unconfirmed export. Its files and metadata must match.', '输入上次未确认导出所对应的 GitLab 片段数字 ID。文件和元数据必须匹配。'],
  gitlabRecoverPending: ['GitLab did not confirm an earlier export. Use More actions to recover the link.', 'GitLab 未确认上次导出。请在「更多操作」中恢复关联。'],
  gitlabSnippetId: ['GitLab snippet ID', 'GitLab 片段 ID'],
  gitlabRecovered: ['GitLab snippet linked.', '已关联 GitLab 片段。'],
  noPluginsInstalled: ['No plugins installed.', '尚未安装插件。'],
  aiPlugins: ['AI', 'AI'],
  mcpServer: ['MCP server', 'MCP 服务'],
  mcpServerSummary: ['Expose snippets to MCP clients over Streamable HTTP.', '通过 Streamable HTTP 向 MCP 客户端开放片段。'],
  mcpServerEnableHelp: ['Serve the MCP endpoint for access tokens with read scope.', '为具有只读权限的访问令牌提供 MCP 端点。'],
  mcpServerEndpoint: ['MCP endpoint', 'MCP 端点'],
  mcpServerEndpointHelp: ['Authenticate with a Nibble access token that has the read scope.', '请使用具有只读权限的 Nibble 访问令牌进行认证。'],
  mcpServerUninstallHelp: ['The MCP endpoint stops answering. Existing snippets and tokens are kept.', 'MCP 端点将停止响应。已存在的片段和令牌会保留。'],
  uninstallPluginQuestion: ['Uninstall this plugin?', '卸载此插件？'], uninstallPluginHelp: ['Sync stops and the settings tab is hidden. Existing snippets and connections are kept.', '同步将停止，设置标签将隐藏。已导入的片段和连接记录会保留。'],
  enablePluginHelp: ['Show GitHub Gist settings and allow scheduled sync.', '显示 GitHub Gist 设置，并允许运行定时同步。'],
  githubClientId: ['GitHub OAuth App Client ID', 'GitHub OAuth App Client ID'],
  githubClientHelp: ['Enable Device Flow in your GitHub OAuth App and paste its Client ID here.', '在 GitHub OAuth App 中启用 Device Flow，再把 Client ID 填到这里。'],
  githubApps: ['Manage GitHub OAuth Apps', '管理 GitHub OAuth App'],
  pluginManaged: ['The deployment configuration supplies this Client ID.', '此 Client ID 由部署配置提供。'],
  syncMode: ['Sync mode', '同步方式'], syncModeHelp: ['Scheduled pushes update linked public or unlisted snippets. Edits on both sides are reported as conflicts.', '定时推送只更新已关联的公开或链接可见片段。两边都修改时会报告冲突。'],
  syncManual: ['Manual only', '仅手动'], syncPull: ['Scheduled pull', '定时拉取'], syncPush: ['Scheduled push', '定时推送'], syncBoth: ['Scheduled two-way sync', '定时双向同步'], syncNow: ['Sync now', '立即同步'],
  interval: ['Sync interval (minutes)', '同步间隔（分钟）'], pull: ['Pull now', '立即拉取'],
  lastSynced: ['Last sync', '上次同步'], never: ['Never', '尚未同步'],
  disconnectQuestion: ['Disconnect GitHub?', '断开 GitHub 连接？'], disconnectHelp: ['Automatic pulls stop. Imported snippets stay in Nibble.', '自动拉取将停止，已导入的片段会保留在 Nibble。'],
  push: ['Push to GitHub', '推送到 GitHub'], pushed: ['Snippet pushed to GitHub.', '片段已推送到 GitHub。'],
  pushQuestion: ['Push this snippet to GitHub?', '将此片段推送到 GitHub？'],
  pushHelp: ['The current files will be sent to your connected GitHub account.', '当前文件将发送到已连接的 GitHub 账户。'],
  pushUnlistedHelp: ['GitHub stores this as a secret gist. Anyone with its link can open it.', 'GitHub 会将其保存为秘密 Gist。知道链接的人都可访问。'],
  providerError: ['The connected service could not complete the request.', '已连接的服务未能完成请求。'],
  tokenHelp: ['Use access tokens with the Nibble API or Git over HTTPS.', '使用访问令牌调用 Nibble API，或通过 HTTPS 使用 Git。'],
  tokenName: ['Token name', '令牌名称'], newToken: ['Generate token', '生成令牌'], noTokens: ['No access tokens have been created.', '尚未创建访问令牌。'],
  tokenOnce: ['Copy this token now. It will not be displayed again.', '请立即复制此令牌。此后将不再显示。'],
  revoke: ['Revoke', '吊销'], revokeQuestion: ['Revoke this token?', '吊销此令牌？'], revokeHelp: ['Any clients using it will lose access.', '使用此令牌的客户端将无法继续访问。'],
  currentUser: ['Signed in as', '当前登录为'], admin: ['Administrator', '管理员'],
  showPassword: ['Show password', '显示密码'], hidePassword: ['Hide password', '隐藏密码'],
  sshKeys: ['SSH keys', 'SSH 密钥'], sshHelp: ['Add a public SSH key to clone and push snippets.', '添加 SSH 公钥后，可克隆和推送片段。'],
  keyLabel: ['Key title', '密钥名称'], publicKey: ['Public key', '公钥'], addKey: ['Add SSH key', '添加 SSH 密钥'],
  noKeys: ['No SSH keys have been added.', '尚未添加 SSH 密钥。'], removeKeyHelp: ['Git clients using this key will lose access.', '使用此密钥的 Git 客户端将无法继续访问。'],
  users: ['Users', '用户'], owner: ['Owner', '所有者'], link: ['Link', '链接'],
  displayName: ['Display name', '昵称'],
  nicknameHelp: ['Leave blank to display your username.', '留空时显示用户名。'],
  about: ['About', '关于'], version: ['Version', '版本'], sourceRepository: ['Source repository', '源码仓库'],
  mascotNext: ['Change pose', '换个表情'],
  mascotReady: ['Nibble is ready to code.', 'Nibble 准备写代码了。'],
  mascotLaughing: ['Nibble is laughing.', 'Nibble 笑出了声。'],
  mascotStar: ['Nibble is holding up a star.', 'Nibble 举起了一颗星星。'],
  mascotSleeping: ['Nibble is taking a nap.', 'Nibble 在打盹。'],
  mascotCheering: ['Nibble is cheering.', 'Nibble 在欢呼。'],
  mascotWinking: ['Nibble is winking.', 'Nibble 眨了眨眼。'],
  mascotCurious: ['Nibble looks puzzled.', 'Nibble 有点困惑。'],
  mascotSmiling: ['Nibble is smiling contentedly.', 'Nibble 满足地笑了。'],
  mascotJumping: ['Nibble is leaping into the air.', 'Nibble 跳了起来。'],
  mascotListening: ['Nibble is listening on headphones.', 'Nibble 戴着耳机在听。'],
  mascotPeeking: ['Nibble is peeking out of a box.', 'Nibble 从纸箱里探出头。'],
  mascotHugging: ['Nibble is cuddling the code window.', 'Nibble 抱紧了代码窗口。'],
  branding: ['Site branding', '站点品牌'], siteName: ['Site name', '站点名称'],
  siteLogo: ['Logo', 'Logo'], siteBrandPreview: ['Header preview', '页眉预览'], chooseSiteLogo: ['Choose logo', '选择 Logo'],
  siteLogoHelp: ['PNG, JPEG, or WebP. Up to 512 KiB and 1024 × 1024 pixels.', '支持 PNG、JPEG、WebP。大小不超过 512 KiB，尺寸不超过 1024 × 1024 像素。'],
  siteLogoReset: ['Use default logo', '使用默认 Logo'],
  renameHelp: ['Use 2–24 letters, digits or dashes. Sign in with your new username. Existing snippet links still work.', '可用 2–24 个字母、数字或连字符。改名后用新用户名登录，已有片段链接仍可访问。'],
  usernameTaken: ['This username is already in use.', '此用户名已被使用。'],
  expires: ['Expiration', '到期时间'], expirationHint: ['The snippet becomes unavailable when this time is reached.', '到达设定时间后，片段将无法访问。'],
  downloadFile: ['Download file', '下载文件'],
  binaryFile: ['Binary file', '二进制文件'],
  binaryEditing: ['This snippet contains binary files. Clone it with Git to edit its files.', '此片段包含二进制文件。请使用 Git 克隆后编辑。'],
  scope: ['Permissions', '权限'], scopeAll: ['Read and write', '读取和写入'], scopeRead: ['Read', '读取'], scopeWrite: ['Write', '写入'],
  administration: ['Administration', '实例管理'], registration: ['Account registration', '账户注册'],
  allowRegistration: ['Allow account registration', '允许账户注册'],
  registrationHint: ['Turning this off blocks new accounts, including registration by invitation.', '关闭后将暂停所有新账户注册，包括通过邀请链接注册。'],
  registrationInviteOnly: ['Registration currently requires a valid invitation.', '当前需要有效邀请才能注册。'],
  registrationClosed: ['Account registration is closed.', '账户注册已关闭。'],
  requireLogin: ['Require sign-in', '要求登录'], requireLoginHint: ['Ask visitors to sign in before browsing snippets.', '访客需先登录才能浏览片段。'],
  invitations: ['Invitations', '邀请'], newInvitation: ['New invitation', '新建邀请'],
  invitationsPaused: ['Invitation links can be used when account registration reopens.', '重新开放账户注册后，仍有效的邀请链接可以继续使用。'],
  createInvitation: ['Create invitation', '创建邀请'], invitationCreated: ['Invitation created.', '邀请已创建。'],
  invitationLimit: ['Registration limit', '注册次数上限'], invitationLimitHelp: ['Enter 0 for unlimited registrations.', '填 0 表示不限次数。'],
  invitationUnlimited: ['Unlimited', '不限次数'], invitationActive: ['Active invitation', '有效邀请'],
  invitationUnavailable: ['Invitation expired or unavailable', '邀请已过期或不可用'], invitationRevoked: ['Revoked invitation', '已撤销的邀请'],
  copyInvitation: ['Copy invitation link', '复制邀请链接'], noInvitations: ['No invitations yet.', '暂无邀请。'],
  invitationLink: ['Invitation link', '邀请链接'], invitationDeleted: ['Invitation deleted.', '邀请已删除。'],
  deleteInvitation: ['Delete this invitation?', '删除这个邀请？'], deleteInvitationHelp: ['The link will expire immediately. People who already registered can still sign in.', '邀请链接将立即失效。已注册的用户仍可登录。'],
  invitedRegistration: ['Create an account using your invitation.', '使用邀请创建账户。'],
  maintenance: ['Maintenance', '维护'], reconcile: ['Repair snippet index', '修复片段索引'],
  reconcileHint: ['Use this if a Git push succeeded but the snippet list, preview or revision is out of date. Nibble checks each repository and refreshes its saved record.', 'Git 推送成功后，如果列表、预览或版本信息没更新，可用此操作扫描仓库并修复对应记录。'],
  reconcileQuestion: ['Scan repositories and repair the snippet index?', '扫描所有仓库并修复片段索引？'],
  snippets: ['Snippets', '代码片段'], noUsers: ['No accounts found.', '未找到用户。'],
  sourceSnippet: ['Original snippet', '源片段'], ownerSnippets: ['Snippets by', '片段作者'],
  newTokenWrite: ['Read and write tokens', '读写令牌'],
  semanticSearch: ['Semantic search', '语义搜索'],
  aiSettings: ['AI', 'AI'], aiProvider: ['AI provider', 'AI 服务商'], aiProviderHint: ['Shared by the assistant and semantic search. The assistant appears only when a provider is set.', '助手和语义搜索共用此配置。只有选择了服务商，助手才会显示。'],
  aiNone: ['Not configured', '未配置'], aiBaseUrl: ['Address', '服务地址'], aiBaseUrlHint: ['Optional. Leave empty to use the provider default.', '可选。留空则使用服务商默认地址。'],
  aiApiKey: ['API key', 'API 密钥'], aiApiKeySaved: ['A key is saved. Leave empty to keep it.', '已保存密钥。留空则保持不变。'], aiApiKeyNotNeeded: ['This provider does not need a key.', '该服务商不需要密钥。'], aiClearKey: ['Remove saved key', '删除已保存的密钥'],
  aiModel: ['Model', '模型'], aiModelHint: ['Used by the assistant. Pick one from the provider list, or type a model name.', '助手使用此模型。可以从服务商列表中选择，也可以直接输入模型名。'],
  aiModelUnset: ['Not selected', '未选择'], aiModelManual: ['Model name', '模型名称'], aiModelFetch: ['Fetch models', '拉取模型'], aiModelFetching: ['Fetching models…', '正在拉取模型…'],
  aiModelListed: ['Models available:', '可用模型数：'], aiModelEmpty: ['The provider returned no models. Type the model name.', '服务商没有返回模型，请直接输入模型名。'],
  aiModelKeyFirst: ['Save the API key first to fetch the model list.', '请先保存 API 密钥，然后再拉取模型列表。'],
  searchManaged: ['The configuration file sets the search backend. Edit it there and restart Nibble.', '搜索后端由配置文件指定。请在配置文件中修改并重启 Nibble。'],
  searchBackend: ['Search backend', '搜索后端'], searchBackendHint: ['Keyword search always works. Semantic search adds results with similar meaning.', '关键词搜索始终可用。语义搜索会补充含义相近的结果。'],
  searchAuto: ['Automatic', '自动'], searchLocal: ['Built-in model', '内置模型'], searchOff: ['Off', '关闭'],
  searchProvider: ['AI provider', 'AI 服务商'], searchProviderHint: ['Set the provider under Settings → Administration → AI.', '请先在「设置 → 实例管理 → AI」中配置服务商。'],
  searchEmbeddingModel: ['Embedding model', '嵌入模型'],
  ollamaUrl: ['Ollama address', 'Ollama 地址'], ollamaModel: ['Ollama model', 'Ollama 模型'],
  localModel: ['Built-in model', '内置模型'], modelSource: ['Download source', '下载来源'],
  embedPrivate: ['Include private snippets', '包含私有片段'], embedPrivateHint: ['Private and unlisted snippets appear only in semantic search for their owner.', '私有和不公开片段只出现在其所有者的语义搜索中。'],
  modelDownloading: ['Downloading model:', '正在下载模型：'], modelDownloadFailed: ['Model download failed:', '模型下载失败：'], modelInstalled: ['Installed', '已安装'],
  downloadModel: ['Download', '下载'],
  assistant: ['Assistant', '助手'], assistantOpen: ['Open assistant', '打开助手'], assistantClose: ['Close assistant', '关闭助手'],
  assistantChat: ['Chat', '对话'], assistantFind: ['Find', '查找'], assistantActions: ['Actions', '快捷操作'],
  assistantGreeting: ['Hi, how can I help?', '你好，有什么可以帮你？'], assistantAsk: ['Ask anything…', '随便问点什么…'], assistantSend: ['Send', '发送'],
  assistantFindHint: ['Search your snippets by meaning', '按含义搜索你的片段'], assistantNewSnippet: ['New snippet', '新建片段'], assistantSettings: ['Settings', '设置'],
  assistantThinking: ['Thinking…', '正在思考…'],
  saving: ['Saving…', '正在保存…'], deleteModelQuestion: ['Delete this model?', '删除这个模型？'], deleteModelHint: ['Semantic search with this model stops working until you download it again.', '删除后，使用该模型的语义搜索将无法工作，需要重新下载。'],

} as const

export type Message = keyof typeof text

const defaults: Preferences = {
  lang: navigator.language.toLowerCase().startsWith('zh') ? 'zh' : 'en',
  theme: 'system',
  codeTheme: 'auto',
  indent: '2',
  lineNumbers: true,
  sidebarCollapsed: false,
}

function read(): Preferences {
  try {
    const stored = JSON.parse(localStorage.getItem('nibble.preferences') ?? '{}')
    if (stored === null || typeof stored !== 'object') return defaults
    return {
      lang: stored.lang === 'zh' || stored.lang === 'en' ? stored.lang : defaults.lang,
      theme: ['system', 'light', 'dark'].includes(stored.theme) ? stored.theme : defaults.theme,
      codeTheme: stored.codeTheme === 'light' || stored.codeTheme === 'one-dark' ? stored.codeTheme : defaults.codeTheme,
      indent: ['2', '4', 'tab'].includes(stored.indent) ? stored.indent : defaults.indent,
      lineNumbers: typeof stored.lineNumbers === 'boolean' ? stored.lineNumbers : defaults.lineNumbers,
      sidebarCollapsed: stored.sidebarCollapsed === true,
    }
  } catch {
    return defaults
  }
}

const PreferencesContext = createContext<{
  prefs: Preferences
  update: (patch: Partial<Preferences>) => void
} | null>(null)

export function PreferenceProvider({ children, embeddedSearch }: { children: ReactNode; embeddedSearch?: string }) {
  const [saved, setPrefs] = useState(read)
  const embedded = embeddedSearch !== undefined
  const embedParams = new URLSearchParams(embeddedSearch)
  const light = embedParams.has('light')
  const dark = embedParams.has('dark')
  const prefs = embedded ? { ...saved, theme: dark ? 'dark' : light ? 'light' : 'system' } as const : saved
  const { lang, theme } = prefs
  useEffect(() => {
    document.documentElement.dataset.codeTheme = prefs.codeTheme
  }, [prefs.codeTheme])
  useEffect(() => {
    const root = document.documentElement
    root.lang = lang === 'zh' ? 'zh-CN' : 'en'
    if (theme === 'system') root.removeAttribute('data-theme')
    else root.dataset.theme = theme
    const appearance = window.matchMedia('(prefers-color-scheme: dark)')
    function syncMode() {
      root.dataset.mode = theme === 'system' ? appearance.matches ? 'dark' : 'light' : theme
    }
    syncMode()
    appearance.addEventListener('change', syncMode)
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
    if (meta) meta.content = theme === 'system' ? 'light dark' : theme
    return () => appearance.removeEventListener('change', syncMode)
  }, [lang, theme])

  useEffect(() => {
    if (embedded) return
    try { localStorage.setItem('nibble.preferences', JSON.stringify({ ...saved, theme: saved.theme === 'system' ? undefined : saved.theme })) } catch { /* Session-local preferences still apply. */ }
  }, [saved, embedded])

  useEffect(() => {
    function sync(event: StorageEvent) {
      if (event.key === 'nibble.preferences' || event.key === null) setPrefs(read())
    }
    window.addEventListener('storage', sync)
    return () => window.removeEventListener('storage', sync)
  }, [])

  function update(patch: Partial<Preferences>) {
    setPrefs(previous => ({ ...previous, ...patch }))
  }

  return <PreferencesContext.Provider value={{ prefs, update }}>{children}</PreferencesContext.Provider>
}

export function usePreferences() {
  const context = useContext(PreferencesContext)
  if (!context) throw new Error('PreferenceProvider is missing')
  const { prefs, update } = context
  const lang = prefs.lang
  const locale = lang === 'zh' ? 'zh-CN' : 'en'
  const t = (key: Message) => text[key][lang === 'zh' ? 1 : 0]
  const date = (value: string) => {
    const parsed = new Date(value)
    if (!Number.isFinite(parsed.valueOf())) return value
    return new Intl.DateTimeFormat(locale, { day: 'numeric', month: 'short', year: 'numeric' }).format(parsed)
  }
  const time = (value: string) => {
    const parsed = new Date(value)
    if (!Number.isFinite(parsed.valueOf())) return value
    return new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(parsed)
  }
  return { prefs, update, lang, t, date, time }
}
