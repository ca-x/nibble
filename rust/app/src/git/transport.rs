//! Smart HTTP CGI and the subprocess boundary for application-authorized SSH.

use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, ensure};

use super::push::{PushContext, PushJournal, ReceivedPush};
use super::{GitStore, RepoAccess, ensure_head_at, git_command, run_git};

/// The Git service the application must authorize for a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitService {
    UploadPack,
    ReceivePack,
}

impl GitService {
    fn parse(service: &str) -> Option<Self> {
        match service {
            "git-upload-pack" => Some(Self::UploadPack),
            "git-receive-pack" => Some(Self::ReceivePack),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::UploadPack => "git-upload-pack",
            Self::ReceivePack => "git-receive-pack",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::UploadPack => "upload-pack",
            Self::ReceivePack => "receive-pack",
        }
    }

    fn access(self) -> RepoAccess {
        match self {
            Self::UploadPack => RepoAccess::Read,
            Self::ReceivePack => RepoAccess::Write,
        }
    }
}

/// A validated smart HTTP route and its Git service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitHttpOperation {
    Advertise(GitService),
    Rpc(GitService),
}

impl GitHttpOperation {
    /// Parses a suffix relative to the authorized gist URL and the raw query string.
    pub(crate) fn parse(method: &str, endpoint: &str, query: Option<&str>) -> Option<Self> {
        let endpoint = endpoint.strip_prefix('/').unwrap_or(endpoint);
        match (method, endpoint, query.filter(|query| !query.is_empty())) {
            ("GET", "info/refs", Some(query)) => {
                GitService::parse(query.strip_prefix("service=")?).map(Self::Advertise)
            }
            ("POST", endpoint, None) => GitService::parse(endpoint).map(Self::Rpc),
            _ => None,
        }
    }

    /// Uses the same service for authorization and dispatch.
    pub(crate) fn service(self) -> GitService {
        match self {
            Self::Advertise(service) | Self::Rpc(service) => service,
        }
    }
}

/// A smart HTTP request whose service has already been authorized by the application.
#[derive(Debug)]
pub(crate) struct GitHttpRequest<'a> {
    pub(crate) operation: GitHttpOperation,
    pub(crate) protocol: Option<&'a str>,
    pub(crate) content_type: Option<&'a str>,
    pub(crate) content_encoding: Option<&'a str>,
    pub(crate) body: &'a [u8],
    pub(crate) push_context: Option<PushContext>,
}

/// The status, response headers, and byte-exact payload returned by `git http-backend`.
#[derive(Debug)]
pub(crate) struct GitHttpResponse {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) push: Option<ReceivedPush>,
}

/// Process exit status and metadata from a successful SSH ref update.
#[derive(Debug)]
pub(crate) struct GitSshResult {
    pub(crate) status: ExitStatus,
    pub(crate) push: Option<ReceivedPush>,
}

/// The sole permitted request from an SSH exec channel or OpenSSH forced command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GitSshCommand<'a> {
    pub(crate) service: GitService,
    pub(crate) owner: &'a str,
    pub(crate) repository: &'a str,
}

/// Stdio for an authorized SSH session. OpenSSH forced commands can inherit it.
#[derive(Debug)]
pub(crate) struct GitSshIo {
    pub(crate) stdin: Stdio,
    pub(crate) stdout: Stdio,
    pub(crate) stderr: Stdio,
}

impl GitSshIo {
    pub(crate) fn inherit() -> Self {
        Self {
            stdin: Stdio::inherit(),
            stdout: Stdio::inherit(),
            stderr: Stdio::inherit(),
        }
    }
}

/// Parses the restricted Git command without invoking a shell or resolving a disk path.
/// The caller looks up the owner and gist, authorizes the service against the SSH key,
/// then passes the internal repository ID to `GitStore::ssh`.
pub(crate) fn parse_ssh_command(command: &str) -> Option<GitSshCommand<'_>> {
    let (service, target) = command.split_once(' ')?;
    let service = GitService::parse(service)?;
    let target = match target.strip_prefix('\'') {
        Some(quoted) => quoted.strip_suffix('\'')?,
        None => target,
    };
    let target = target.strip_prefix('/').unwrap_or(target);
    let (owner, repository) = target.split_once('/')?;
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    let valid_component = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with('.')
            && part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    (valid_component(owner) && valid_component(repository)).then_some(GitSshCommand {
        service,
        owner,
        repository,
    })
}

impl GitStore {
    /// Runs the app-authorized operation with Git's own smart HTTP CGI backend.
    pub(crate) fn http(&self, id: &str, request: GitHttpRequest<'_>) -> Result<GitHttpResponse> {
        let service = request.operation.service();
        let access = match request.operation {
            GitHttpOperation::Advertise(_) => RepoAccess::Read,
            GitHttpOperation::Rpc(_) => service.access(),
        };
        let _lock = self.lock_repo(id, access)?;
        let repository = self.repository(id)?;
        let content_encoding = request.content_encoding.unwrap_or("");
        if !matches!(content_encoding, "" | "identity" | "gzip" | "x-gzip") {
            return Ok(GitHttpResponse {
                status: 415,
                headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
                body: b"Unsupported Git request content encoding\n".to_vec(),
                push: None,
            });
        }
        let (method, path, query) = match request.operation {
            GitHttpOperation::Advertise(_) => {
                ("GET", "info/refs", format!("service={}", service.name()))
            }
            GitHttpOperation::Rpc(_) => ("POST", service.name(), String::new()),
        };
        let mut command = git_command();
        command.args(["-c", "http.getanyfile=false"]);
        match service {
            GitService::UploadPack => {
                command.args(["-c", "http.receivepack=false"]);
            }
            GitService::ReceivePack => {
                command.args(["-c", "http.receivepack=true"]);
                configure_receive_pack(&mut command);
            }
        }
        let receiving = request.operation == GitHttpOperation::Rpc(GitService::ReceivePack);
        let journal = if receiving {
            start_journal(self, id, request.push_context.as_ref(), &mut command)?
        } else {
            None
        };
        command
            .arg("http-backend")
            .env("GIT_PROJECT_ROOT", &self.root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("PATH_INFO", format!("/{id}/{path}"))
            .env("REQUEST_METHOD", method)
            .env("QUERY_STRING", query)
            .env("CONTENT_TYPE", request.content_type.unwrap_or(""))
            .env("CONTENT_LENGTH", request.body.len().to_string())
            .env("HTTP_CONTENT_ENCODING", content_encoding)
            .env_remove("PATH_TRANSLATED")
            .env_remove("REMOTE_USER")
            .env_remove("REMOTE_ADDR")
            .env_remove("HTTP_GIT_PROTOCOL");
        if let Some(protocol) = protocol_version(request.protocol) {
            command.env("HTTP_GIT_PROTOCOL", protocol);
        }
        let mut response = parse_cgi(run_git(command, request.body)?)?;
        if response.status == 200 && receiving {
            ensure_head_at(&repository)?;
        }
        if let Some(journal) = journal {
            response.push = journal.finish(self, id)?;
        }
        Ok(response)
    }

    /// Runs a single authorized Git service using caller-supplied stdio and no shell.
    /// Authentication, gist resolution, and ACL checks precede this call.
    pub(crate) fn ssh(
        &self,
        id: &str,
        service: GitService,
        protocol: Option<&str>,
        streams: GitSshIo,
        push_context: Option<PushContext>,
    ) -> Result<GitSshResult> {
        let _lock = self.lock_repo(id, service.access())?;
        let repository = self.repository(id)?;
        let mut command = git_command();
        let journal = if service == GitService::ReceivePack {
            configure_receive_pack(&mut command);
            start_journal(self, id, push_context.as_ref(), &mut command)?
        } else {
            None
        };
        command
            .arg(service.command())
            .arg(std::path::absolute(&repository)?)
            .stdin(streams.stdin)
            .stdout(streams.stdout)
            .stderr(streams.stderr);
        if let Some(protocol) = protocol_version(protocol) {
            command.env("GIT_PROTOCOL", protocol);
        }
        let status = command
            .status()
            .with_context(|| format!("run git {} for SSH", service.command()))?;
        if status.success() && service == GitService::ReceivePack {
            ensure_head_at(&repository)?;
        }
        let push = journal
            .map(|journal| journal.finish(self, id))
            .transpose()?
            .flatten();
        Ok(GitSshResult { status, push })
    }
}

fn start_journal(
    store: &GitStore,
    id: &str,
    context: Option<&PushContext>,
    command: &mut Command,
) -> Result<Option<PushJournal>> {
    context
        .map(|context| {
            let journal = PushJournal::begin(store, id, context)?;
            journal.configure(command);
            Ok(journal)
        })
        .transpose()
}

fn configure_receive_pack(command: &mut Command) {
    command.args([
        "-c",
        "receive.denyDeleteCurrent=refuse",
        "-c",
        "receive.denyNonFastForwards=true",
        "-c",
        "receive.fsckObjects=true",
        "-c",
        "receive.maxInputSize=32m",
        "-c",
        "receive.advertisePushOptions=true",
    ]);
}

fn protocol_version(protocol: Option<&str>) -> Option<&str> {
    // The pack services only need the Git protocol version from the request.
    protocol?
        .split(':')
        .find(|value| matches!(*value, "version=1" | "version=2"))
}

fn parse_cgi(mut output: Vec<u8>) -> Result<GitHttpResponse> {
    let header_end = output
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .context("Git HTTP backend returned no CGI header delimiter")?;
    let body = output.split_off(header_end + 4);
    let header =
        std::str::from_utf8(&output[..header_end]).context("invalid Git CGI response header")?;
    let mut status = 200;
    let mut headers = Vec::new();
    for line in header.split("\r\n") {
        let (name, value) = line.split_once(':').context("malformed Git CGI header")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("status") {
            status = value
                .split_ascii_whitespace()
                .next()
                .context("missing Git HTTP status")?
                .parse()?;
            ensure!((100..600).contains(&status), "invalid Git HTTP status");
        } else {
            headers.push((name.to_owned(), value.to_owned()));
        }
    }
    Ok(GitHttpResponse {
        status,
        headers,
        body,
        push: None,
    })
}
