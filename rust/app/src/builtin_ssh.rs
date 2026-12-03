//! Public-key Git transport for installations without a separate OpenSSH daemon.

use std::{
    fs, io,
    io::{PipeReader, PipeWriter, Write},
    net::SocketAddr,
    path::Path,
    process::ExitStatus,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use rand::{RngCore, rngs::OsRng};
use russh::{
    Channel, ChannelId, ChannelReadHalf, ChannelWriteHalf, MethodKind, MethodSet,
    keys::{
        HashAlg, PrivateKey,
        ssh_key::{
            LineEnding,
            private::{Ed25519Keypair, KeypairData},
        },
    },
    server::{
        self, Auth, ChannelOpenHandle, Handler, Msg, Server as _, Session, VerifiedPublicKey,
    },
};
use tokio::{
    fs::File, io::AsyncWriteExt as _, net::TcpListener, sync::Semaphore, task::JoinHandle,
};

use crate::{
    App,
    git::{GitService, GitSshIo, parse_ssh_command},
    transport,
};

const HOST_KEY: &str = "ssh_host_ed25519_key";
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
// Each transfer can hold several blocking pipe operations.
const CONCURRENT_TRANSFERS: usize = 16;

/// Starts serving Git over SSH when the deployment enables the built-in listener.
///
/// # Errors
/// Returns an error if the SSH host key cannot be read or the port cannot be bound.
pub(crate) async fn listen(app: &App) -> Result<Option<JoinHandle<()>>> {
    if app.config.ssh_mode != "builtin" {
        return Ok(None);
    }
    let address = SocketAddr::new(app.config.ssh_host, app.config.ssh_port);
    let socket = TcpListener::bind(address)
        .await
        .with_context(|| format!("listen for Git SSH on {address}"))?;
    let key_path = app.config.data_dir.join(HOST_KEY);
    let key = tokio::task::spawn_blocking(move || host_key(&key_path)).await??;
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::PublicKey);
    let config = Arc::new(server::Config {
        keys: vec![key],
        methods,
        inactivity_timeout: Some(IDLE_TIMEOUT),
        ..Default::default()
    });
    let mut server = SshServer {
        app: app.clone(),
        transfers: Arc::new(Semaphore::new(CONCURRENT_TRANSFERS)),
    };
    tracing::info!(address = %socket.local_addr()?, "Git SSH listening");
    Ok(Some(tokio::spawn(async move {
        if let Err(error) = server.run_on_socket(config, &socket).await {
            tracing::error!(%error, "Git SSH listener stopped");
        }
    })))
}

fn host_key(path: &Path) -> Result<PrivateKey> {
    let parent = path
        .parent()
        .context("SSH host key needs a parent directory")?;
    let read = || PrivateKey::read_openssh_file(path).context("read SSH host key");
    match fs::metadata(path) {
        Ok(_) => return read(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect SSH host key"),
    }
    fs::create_dir_all(parent).context("create SSH host key directory")?;
    let mut seed = [0; 32];
    OsRng
        .try_fill_bytes(&mut seed)
        .context("get randomness for SSH host key")?;
    let pair = Ed25519Keypair::from_seed(&seed);
    let key = PrivateKey::new(KeypairData::Ed25519(pair), "Nibble SSH")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).context("stage SSH host key")?;
    temp.write_all(key.to_openssh(LineEnding::LF)?.as_bytes())?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(key),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => read(),
        Err(error) => Err(error).context("publish SSH host key"),
    }
}

struct SshServer {
    app: App,
    transfers: Arc<Semaphore>,
}

impl server::Server for SshServer {
    type Handler = Connection;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Self::Handler {
        Connection {
            app: self.app.clone(),
            transfers: Arc::clone(&self.transfers),
            fingerprint: None,
            channel: None,
            protocol: None,
            command_started: false,
        }
    }

    fn handle_session_error(&mut self, error: russh::Error) {
        tracing::debug!(%error, "Git SSH session ended");
    }
}

struct Connection {
    app: App,
    transfers: Arc<Semaphore>,
    fingerprint: Option<String>,
    channel: Option<Channel<Msg>>,
    protocol: Option<String>,
    command_started: bool,
}

impl Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        username: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if self
            .app
            .config
            .ssh_user
            .as_deref()
            .is_some_and(|user| user != username)
        {
            return Ok(Auth::reject());
        }
        let fingerprint = key.public_key.fingerprint(HashAlg::Sha256).to_string();
        match transport::by_fingerprint(&self.app, &fingerprint).await {
            Ok(Some(_)) => {
                self.fingerprint = Some(fingerprint);
                Ok(Auth::Accept)
            }
            Ok(None) => Ok(Auth::reject()),
            Err(error) => {
                tracing::error!(?error, "SSH key lookup failed");
                Ok(Auth::reject())
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.fingerprint.is_some() && self.channel.is_none() && !self.command_started {
            self.channel = Some(channel);
            reply.accept().await;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .channel
            .as_ref()
            .is_some_and(|pending| pending.id() == channel)
        {
            self.channel = None;
            self.protocol = None;
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .channel
            .take_if(|pending| pending.id() == channel)
            .is_some()
        {
            self.protocol = None;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .channel
            .as_ref()
            .is_some_and(|pending| pending.id() == channel)
            && name == "GIT_PROTOCOL"
            && matches!(value, "version=1" | "version=2")
        {
            self.protocol = Some(value.to_owned());
            session.channel_success(channel)
        } else {
            session.channel_failure(channel)
        }
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = std::str::from_utf8(data)
            .ok()
            .filter(|command| parse_ssh_command(command).is_some());
        let (Some(command), Some(fingerprint)) = (command, self.fingerprint.as_ref()) else {
            return session.channel_failure(id);
        };
        let Ok(permit) = Arc::clone(&self.transfers).try_acquire_owned() else {
            return session.channel_failure(id);
        };
        let Some(channel) = self.channel.take_if(|pending| pending.id() == id) else {
            return session.channel_failure(id);
        };
        self.command_started = true;
        session.channel_success(id)?;
        let app = self.app.clone();
        let fingerprint = fingerprint.clone();
        let command = command.to_owned();
        let protocol = self.protocol.take();
        tokio::spawn(async move {
            let _permit = permit;
            serve(app, channel, fingerprint, command, protocol).await;
        });
        Ok(())
    }
}

async fn serve(
    app: App,
    channel: Channel<Msg>,
    fingerprint: String,
    command: String,
    protocol: Option<String>,
) {
    let (input, output) = channel.split();
    let status = match execute(&app, input, &output, &fingerprint, &command, protocol).await {
        Ok(status) => status
            .code()
            .and_then(|code| u32::try_from(code).ok())
            .unwrap_or(1),
        Err(error) => {
            tracing::debug!(%error, "Git SSH command failed");
            let _ = output
                .extended_data(1, &b"Git repository unavailable.\n"[..])
                .await;
            1
        }
    };
    let _ = output.exit_status(status).await;
    let _ = output.eof().await;
    let _ = output.close().await;
}

async fn execute(
    app: &App,
    input: ChannelReadHalf,
    output: &ChannelWriteHalf<Msg>,
    fingerprint: &str,
    command: &str,
    protocol: Option<String>,
) -> Result<ExitStatus> {
    let command = parse_ssh_command(command).context("invalid Git SSH request")?;
    let write = command.service == GitService::ReceivePack;
    let _writer = if write {
        Some(app.writer.lock().await)
    } else {
        None
    };
    let user = transport::by_fingerprint(app, fingerprint)
        .await
        .map_err(|error| anyhow::anyhow!("SSH key lookup failed: {error:?}"))?
        .context("SSH key no longer registered")?;
    let row = transport::access(
        app,
        Some(&user),
        command.owner,
        command.repository,
        command.service,
    )
    .await
    .map_err(|error| anyhow::anyhow!("Git SSH repository unavailable: {error:?}"))?;

    let (git_stdin, ssh_input) = io::pipe()?;
    let (ssh_output, git_stdout) = io::pipe()?;
    let (ssh_error, git_stderr) = io::pipe()?;
    let git = Arc::clone(&app.git);
    let id = row.id.clone();
    let service = command.service;
    let context = write.then(|| transport::push_context(&row));
    let mut child = tokio::task::spawn_blocking(move || {
        git.ssh(
            &id,
            service,
            protocol.as_deref(),
            GitSshIo {
                stdin: git_stdin.into(),
                stdout: git_stdout.into(),
                stderr: git_stderr.into(),
            },
            context,
        )
    });
    let wait = async {
        tokio::select! {
            result = &mut child => result,
            result = copy_input(input, ssh_input) => {
                if let Err(error) = result {
                    tracing::debug!(%error, "Git SSH input stopped");
                }
                child.await
            }
        }
    };
    let (status, stdout, stderr) = tokio::join!(
        wait,
        output.data(pipe_input(ssh_output)),
        output.extended_data(1, pipe_input(ssh_error)),
    );
    let result = status??;
    if let Some(push) = result.push {
        transport::publish_push_options(app, push)
            .await
            .map_err(|error| {
                anyhow::anyhow!("Git push metadata pending reconciliation: {error:?}")
            })?;
    }
    if write
        && result.status.success()
        && let Err(error) = transport::refresh(app, row).await
    {
        tracing::warn!(?error, "Git SSH write requires metadata reconciliation");
    }
    stdout?;
    stderr?;
    Ok(result.status)
}

async fn copy_input(mut channel: ChannelReadHalf, pipe: PipeWriter) -> io::Result<()> {
    let mut source = channel.make_reader();
    #[cfg(unix)]
    let handle = std::os::fd::OwnedFd::from(pipe);
    #[cfg(windows)]
    let handle = std::os::windows::io::OwnedHandle::from(pipe);
    let mut sink = File::from_std(fs::File::from(handle));
    tokio::io::copy(&mut source, &mut sink).await?;
    sink.flush().await
}

fn pipe_input(pipe: PipeReader) -> File {
    #[cfg(unix)]
    let handle = std::os::fd::OwnedFd::from(pipe);
    #[cfg(windows)]
    let handle = std::os::windows::io::OwnedHandle::from(pipe);
    File::from_std(fs::File::from(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_is_stable_and_does_not_replace_invalid_data() -> Result<()> {
        let state = tempfile::tempdir()?;
        let path = state.path().join(HOST_KEY);
        let first = host_key(&path)?;
        let second = host_key(&path)?;
        assert_eq!(first.public_key(), second.public_key());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        }
        fs::write(&path, b"invalid host key")?;
        assert!(host_key(&path).is_err());
        assert_eq!(fs::read(path)?, b"invalid host key");
        Ok(())
    }
}
