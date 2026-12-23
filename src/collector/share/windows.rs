//! Windows peer transport. Named pipes are machine-wide, so in addition
//! to rejecting remote connections, require a fresh per-owner secret from
//! the account's LocalAppData directory before sending any host data.
use anyhow::{Result, ensure};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};

type Secret = [u8; 32];

fn pipe_name(id: &[u8; 16]) -> String {
    format!(r"\\.\pipe\rex-monitor-{:032x}", u128::from_le_bytes(*id))
}

pub(super) struct Listener {
    next: NamedPipeServer,
    name: String,
    secret: Secret,
}

impl Listener {
    pub(super) fn bind(path: &Path) -> Result<Self> {
        let mut record = [0u8; 48];
        getrandom::fill(&mut record).map_err(|e| anyhow::anyhow!("pipe randomness: {e}"))?;
        let name = pipe_name(record[..16].try_into()?);
        let next = ServerOptions::new()
            .reject_remote_clients(true)
            .first_pipe_instance(true)
            .create(&name)?;
        // Publish only once the first instance is reserved. Followers retry
        // missing/incomplete records while the owner is starting up.
        std::fs::write(path, record)?;
        Ok(Self {
            next,
            name,
            secret: record[16..].try_into()?,
        })
    }

    pub(super) async fn accept(&mut self) -> Result<(Incoming, ())> {
        self.next.connect().await?;
        // Always keep an open instance so another process can't claim the name.
        let next = ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.name)?;
        let stream = std::mem::replace(&mut self.next, next);
        Ok((
            Incoming {
                stream,
                secret: self.secret,
            },
            (),
        ))
    }
}

pub(super) struct Incoming {
    stream: NamedPipeServer,
    secret: Secret,
}

impl Incoming {
    pub(super) async fn authenticate(mut self) -> Result<NamedPipeServer> {
        let mut supplied = [0; 32];
        tokio::time::timeout(
            Duration::from_secs(3),
            self.stream.read_exact(&mut supplied),
        )
        .await??;
        ensure!(supplied == self.secret, "invalid collector handshake");
        Ok(self.stream)
    }
}

pub(super) async fn connect(path: &Path) -> Result<NamedPipeClient> {
    let record = std::fs::read(path)?;
    ensure!(record.len() == 48, "incomplete collector endpoint");
    let name = pipe_name(record[..16].try_into()?);
    let mut stream = ClientOptions::new().open(name)?;
    stream.write_all(&record[16..]).await?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wrong_secret_cannot_read_frames_and_replacement_has_new_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("endpoint");
        let mut server = Listener::bind(&path).unwrap();
        let original = std::fs::read(&path).unwrap();
        let mut client = ClientOptions::new().open(&server.name).unwrap();
        client.write_all(&[0; 32]).await.unwrap();
        let (incoming, _) = server.accept().await.unwrap();
        assert!(incoming.authenticate().await.is_err());
        drop(server);
        let _replacement = Listener::bind(&path).unwrap();
        assert_ne!(std::fs::read(&path).unwrap(), original);
    }
}
