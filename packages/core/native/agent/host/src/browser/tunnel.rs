//! Connections made from this computer for the pages of a browser that is on another one.
use super::super::shell::locked;
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{Mutex as Turn, watch},
};

const LIMIT: usize = 64;
/// The most one call carries.
pub const CHUNK: usize = 64 * 1024;
const CONNECT: Duration = Duration::from_secs(10);
const CLOSED: &str = "Browser tunnel is closed or unknown.";
const UNWRITABLE: &str = "Browser tunnel is not writable.";

struct Tunnel {
    /// Nothing once all was read.
    read: Turn<Option<OwnedReadHalf>>,
    /// Nothing once all was written.
    write: Turn<Option<OwnedWriteHalf>>,
    closed: watch::Sender<bool>,
}

impl Tunnel {
    /// Works until someone closes it.
    async fn during<T>(&self, work: impl Future<Output = io::Result<T>>) -> Result<T, String> {
        let mut closed = self.closed.subscribe();
        tokio::select! {
            _ = closed.wait_for(|closed| *closed) => Err(CLOSED.into()),
            done = work => done.map_err(|error| error.to_string()),
        }
    }
}

/// Those of one attached browser. They close with it.
pub struct Tunnels {
    /// Without a connection while it is being made.
    open: Mutex<HashMap<String, Option<Arc<Tunnel>>>>,
    gone: watch::Sender<bool>,
}

/// Gives up a place unless the work it was taken for is done.
struct Place<'a>(&'a Tunnels, &'a str, bool);
impl Drop for Place<'_> {
    fn drop(&mut self) {
        if !self.2 {
            self.0.close(self.1);
        }
    }
}

impl Default for Tunnels {
    fn default() -> Self {
        Self {
            open: Mutex::default(),
            gone: watch::channel(false).0,
        }
    }
}

impl Tunnels {
    pub fn dispose(&self) {
        self.gone.send_replace(true);
        for (_, tunnel) in locked(&self.open).drain() {
            if let Some(tunnel) = tunnel {
                tunnel.closed.send_replace(true);
            }
        }
    }

    pub fn close(&self, id: &str) {
        if let Some(Some(tunnel)) = locked(&self.open).remove(id) {
            tunnel.closed.send_replace(true);
        }
    }

    fn find(&self, id: &str) -> Option<Arc<Tunnel>> {
        locked(&self.open).get(id)?.clone()
    }

    pub async fn open(&self, id: String, host: &str, port: u16) -> Result<String, String> {
        {
            let mut open = locked(&self.open);
            if *self.gone.borrow() {
                return Err("Browser attachment is closed.".into());
            }
            if open.len() >= LIMIT {
                return Err(format!(
                    "Browser attachment has reached its {LIMIT}-connection limit."
                ));
            }
            open.insert(id.clone(), None);
        }
        let mut place = Place(self, &id, false);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let mut gone = self.gone.subscribe();
        let made = tokio::select! {
            _ = gone.wait_for(|gone| *gone) => return Err("Browser attachment is closed.".into()),
            made = tokio::time::timeout(CONNECT, TcpStream::connect((host, port))) => made,
        };
        let made = made.map_err(|_| "Browser tunnel target connection timed out.")?;
        let made = made.map_err(|error| error.to_string())?;
        // Only makes small exchanges faster.
        let _ = made.set_nodelay(true);
        let (read, write) = made.into_split();
        let tunnel = Arc::new(Tunnel {
            read: Turn::new(Some(read)),
            write: Turn::new(Some(write)),
            closed: watch::channel(false).0,
        });
        match locked(&self.open).get_mut(&id) {
            Some(own) => *own = Some(tunnel),
            None => return Err("Browser attachment is closed.".into()),
        }
        place.2 = true;
        drop(place);
        Ok(id)
    }

    /// What came next, and whether it was the end.
    pub async fn read(&self, id: &str) -> Result<(Vec<u8>, bool), String> {
        let tunnel = self.find(id).ok_or(CLOSED)?;
        let mut half = tunnel
            .read
            .try_lock()
            .map_err(|_| "Only one read may be pending per browser tunnel.")?;
        let Some(own) = half.as_mut() else {
            return Ok((vec![], true));
        };
        let mut bytes = vec![0; CHUNK];
        // Reading takes nothing from the line until it is done, so it can be given up.
        let size = match tunnel.during(own.read(&mut bytes)).await {
            Ok(size) => size,
            Err(reason) => {
                self.close(id);
                return Err(reason);
            }
        };
        bytes.truncate(size);
        if size == 0 {
            *half = None;
            if tunnel.write.try_lock().is_ok_and(|own| own.is_none()) {
                self.close(id);
            }
        }
        Ok((bytes, size == 0))
    }

    pub async fn write(&self, id: &str, bytes: &[u8], end: bool) -> Result<(), String> {
        let tunnel = self.find(id).ok_or(UNWRITABLE)?;
        let mut half = tunnel
            .write
            .try_lock()
            .map_err(|_| "Only one write may be pending per browser tunnel.")?;
        let own = half.as_mut().ok_or(UNWRITABLE)?;
        // One that is given up may have written a part.
        let mut place = Place(self, id, false);
        let work = async {
            own.write_all(bytes).await?;
            if end {
                own.shutdown().await?;
            }
            Ok(())
        };
        let done = tunnel.during(work).await;
        // What was received can still be read after the other side stopped listening.
        place.2 = true;
        done?;
        if end {
            *half = None;
            if tunnel.read.try_lock().is_ok_and(|own| own.is_none()) {
                self.close(id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn both_directions_end_on_their_own() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let echo = tokio::spawn(async move {
            let (mut line, _) = listener.accept().await.unwrap();
            let mut all = Vec::new();
            line.read_to_end(&mut all).await.unwrap();
            line.write_all(&all).await.unwrap();
        });
        let tunnels = Tunnels::default();
        let id = tunnels.open("a".into(), "127.0.0.1", port).await.unwrap();
        tunnels.write(&id, b"one ", false).await.unwrap();
        tunnels.write(&id, b"two", true).await.unwrap();
        assert_eq!(
            tunnels.write(&id, b"", false).await.unwrap_err(),
            UNWRITABLE
        );
        let mut heard = Vec::new();
        loop {
            let (bytes, end) = tunnels.read(&id).await.unwrap();
            heard.extend(bytes);
            if end {
                break;
            }
        }
        assert_eq!(heard, b"one two");
        assert_eq!(tunnels.read(&id).await.unwrap_err(), CLOSED);
        echo.await.unwrap();
    }

    #[tokio::test]
    async fn closing_ends_what_waits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tunnels = Tunnels::default();
        let id = tunnels.open("a".into(), "127.0.0.1", port).await.unwrap();
        let (read, again, ()) = tokio::join!(tunnels.read(&id), tunnels.read(&id), async {
            tokio::task::yield_now().await;
            tunnels.dispose();
        });
        assert_eq!(read.unwrap_err(), CLOSED);
        assert!(again.unwrap_err().starts_with("Only one read"));
        assert!(tunnels.open("b".into(), "127.0.0.1", port).await.is_err());
    }
}
