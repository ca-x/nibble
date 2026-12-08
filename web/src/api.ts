export type User = { id: string | number; username: string; admin: boolean; email?: string; display_name?: string }
export type BuildInfo = { version: string; repository: string }
export type RegistrationPolicy = 'open' | 'invitation_only' | 'closed'
export type Session = { user: User | null; gist_write: boolean; registration_open: boolean; registration_policy: RegistrationPolicy; github_device_enabled: boolean; enabled_plugins?: string[]; upload_enabled?: boolean; comments_enabled?: boolean; instance_name?: string; instance_logo?: string; build?: BuildInfo; require_login?: boolean; oauth_providers?: { name: string; label: string }[]; ai_enabled?: boolean }
export type SiteBranding = { name: string | null; default_name: string; logo_url: string; revision: string }
export type Visibility = 'public' | 'unlisted' | 'private'
export type Scope = 'mine' | 'public' | 'starred' | 'forked'

export type GistSummary = {
  id: string
  title: string
  description: string
  visibility: Visibility
  topics: string[]
  owner: string
  owner_display_name?: string
  owner_profile_visible?: boolean
  created_at: string
  updated_at: string
  archived: boolean
  history_enabled?: boolean
  stars: number
  forks: number
  file_count: number
  preview_filename?: string | null
  preview?: string | null
  starred: boolean
  github_id?: string | null
  revision?: string | null
  version?: string | null
  clone_url?: string | null
  named_path?: string | null
  expires_at?: string | null
  fork_of?: string | null
  ssh_url?: string | null
}

export type SearchMatch = { filename: string; line: number | null; end_line?: number; preview: string }
export type Gist = GistSummary & { files: Record<string, string>; binary_files?: string[] }
export type GistListing = { gists: (GistSummary & { matches?: SearchMatch[] })[]; total: number; search_mode?: 'keyword' | 'hybrid' | 'indexing' | 'unavailable' | 'refreshing' }
export type GistInput = Pick<Gist, 'title' | 'description' | 'visibility' | 'topics' | 'files'> & {
  revision?: string | null
  version?: string | null
  message?: string
  archived?: boolean
  expires_at?: string | null
  slug?: string
}
export type Revision = { sha: string; message: string; author: string; date: string }
export type RevisionDiff = { sha: string; patch: string; truncated: boolean }
export type Comment = { id: string | number; body: string; author: string; author_display_name?: string; created_at: string }

export function preferredName(username: string, nickname?: string) {
  return nickname?.trim() || username
}
export type GitHubStatus = {
  enabled: boolean
  connected: boolean
  username: string | null
  auto_pull: boolean
  auto_push: boolean
  interval_minutes: number
  last_sync: string | null
  error: string | null
}
export type GitLabStatus = GitHubStatus & { base_url: string }
export type GitLabLink = { url: string | null; recovery_required: boolean }
export type DeviceCode = { user_code: string; verification_uri: string; interval: number; expires_in: number }
export type DeviceStatus = { status: 'pending' | 'slow_down' | 'connected' | 'expired' | 'denied'; interval: number }
export type SyncResult = { imported: number; updated: number; pushed: number; conflicts: number; skipped: number }
export type Plugin = { id: string; category: 'sync' | 'formatting' | 'ai'; version: string; installed: boolean; enabled: boolean; managed: boolean; client_id?: string | null; base_url?: string; endpoint?: string }
export type Token = { id: string | number; name: string; created_at: string; token?: string; scope?: TokenScope }
export type TokenScope = 'read' | 'write' | 'all'
export type SshKey = { id: string | number; name: string; fingerprint?: string; created_at: string }

export class ApiError extends Error {
  status: number
  detail: string | undefined

  constructor(status: number, detail?: string) {
    super(detail ?? `HTTP ${status}`)
    this.status = status
    this.detail = detail
  }
}

type Options = { method?: 'GET' | 'POST' | 'PATCH' | 'PUT' | 'DELETE'; body?: unknown; signal?: AbortSignal; credentials?: RequestCredentials }

export async function api<T>(path: string, { method = 'GET', body, signal, credentials = 'same-origin' }: Options = {}): Promise<T> {
  const response = await fetch(`/api${path}`, {
    method,
    signal,
    credentials,
    headers: { Accept: 'application/json', ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!response.ok) {
    const result = await response.json().catch(() => null)
    const detail = result && (result.error || result.message)
    throw new ApiError(response.status, typeof detail === 'string' ? detail : undefined)
  }
  if (response.status === 204 || response.headers.get('content-length') === '0') return undefined as T
  const content = await response.text()
  return content ? JSON.parse(content) as T : undefined as T
}

export function gistApi(id: string) {
  return `/gists/${encodeURIComponent(id)}`
}

export function rawUrl(id: string, file: string, revision?: string) {
  const filename = file.split('/').map(encodeURIComponent).join('/')
  return `/api${gistApi(id)}/raw/${filename}${revision ? `?revision=${encodeURIComponent(revision)}` : ''}`
}

export function archiveUrl(id: string, revision?: string) {
  return `/api${gistApi(id)}/archive${revision ? `?revision=${encodeURIComponent(revision)}` : ''}`
}
export type AiProviderOption = { id: string; requires_key: boolean }
export type AiSettings = { provider: string | null; base_url: string | null; has_key: boolean; model: string | null; revision: string; providers: AiProviderOption[] }
export type AiModel = { id: string; owned_by?: string; created?: number; context?: number; output?: number }
export type AiModelList = { provider: string; models: AiModel[] }
export type SearchModelStatus = { id: 'minilm' | 'qwen3'; label: string; dimension: number; total_bytes: number; downloaded_bytes: number; installed: boolean }
export type SearchSettings = {
  backend: 'auto' | 'ollama' | 'local' | 'provider' | 'off'
  ollama_url: string | null
  ollama_model: string | null
  local_model: 'minilm' | 'qwen3'
  model_source: 'huggingface' | 'modelscope'
  embed_private: boolean
  revision: string
  managed: boolean
  download: { state: 'downloading' | 'ready' | 'error'; downloaded: number; error: string | null } | null
  models: SearchModelStatus[]
  ai_model: string | null
  ai_provider: string | null
}
