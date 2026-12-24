use crate::query::State;
use pulse_core::Snapshot;
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_CLIENTS: usize = 8;
const REQUEST: usize = 4096;
const RESPONSE: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(2);

fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
fn directory() -> PathBuf {
    PathBuf::from(format!("/private/tmp/local.pulse.monitor-{}", uid()))
}
fn private(dir: &Path) -> io::Result<()> {
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != uid() || m.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn check_peer(s: &UnixStream) -> io::Result<()> {
    let (mut id, mut group) = (0, 0);
    if unsafe { libc::getpeereid(s.as_raw_fd(), &mut id, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if id != uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

// One command per connection. The stdio bridge never holds an idle session open.
pub fn request(name: &str, arguments: &Value) -> io::Result<Value> {
    let dir = directory();
    private(&dir)?;
    exchange(&dir.join("mcp.sock"), name, arguments)
}
fn exchange(path: &Path, name: &str, arguments: &Value) -> io::Result<Value> {
    let mut bytes = serde_json::to_vec(&json!({"name":name,"arguments":arguments}))?;
    if bytes.len() >= REQUEST {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    bytes.push(b'\n');
    let mut socket = UnixStream::connect(path)?;
    check_peer(&socket)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.write_all(&bytes)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut buf = [0u8; 8192];
    let mut answer = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        let mut fd = watch(&socket, libc::POLLIN);
        match unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) } {
            0 => return Err(io::ErrorKind::TimedOut.into()),
            -1 => return Err(io::Error::last_os_error()),
            _ => {}
        }
        let n = socket.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if answer.len() + n > RESPONSE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        answer.extend_from_slice(&buf[..n]);
    }
    Ok(serde_json::from_slice(&answer)?)
}

pub struct Server {
    path: PathBuf,
    _lock: File,
    state: Arc<Mutex<Option<State>>>,
    _stop: UnixStream,
}
impl Server {
    pub fn start() -> io::Result<Self> {
        Self::bind(&directory())
    }
    fn bind(dir: &Path) -> io::Result<Self> {
        match DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        private(dir)?;
        // An OS lock distinguishes a crashed instance's socket from a live one.
        let lock = File::open(dir)?;
        lock.try_lock()?;
        let path = dir.join("mcp.sock");
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.file_type().is_socket() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::remove_file(&path)?;
        }
        let (stop, receiver) = UnixStream::pair()?;
        let listener = UnixListener::bind(&path)?;
        let server = Self {
            path,
            _lock: lock,
            state: Arc::new(Mutex::new(Some(State::default()))),
            _stop: stop,
        };
        fs::set_permissions(&server.path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let state = server.state.clone();
        std::thread::Builder::new()
            .name("pulse-mcp".into())
            .spawn(move || serve(listener, receiver, state))?;
        Ok(server)
    }
    pub fn publish(
        &self,
        snapshot: Option<Arc<Snapshot>>,
        period: Duration,
        paused: bool,
        failed: bool,
    ) {
        *self.state.lock().unwrap() = Some(State {
            snapshot,
            period,
            paused,
            failed,
        });
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        // Revoke pending calls before unlinking. Closing _stop also wakes idle poll.
        *self.state.lock().unwrap() = None;
        let _ = fs::remove_file(&self.path);
    }
}

struct Client {
    socket: UnixStream,
    deadline: Instant,
    input: Vec<u8>,
    output: Vec<u8>,
    sent: usize,
}

type Shared = Arc<Mutex<Option<State>>>;
impl Client {
    fn advance(&mut self, state: &Shared) -> io::Result<bool> {
        if self.output.is_empty() {
            let mut buf = [0; REQUEST];
            let n = self.socket.read(&mut buf)?;
            if n == 0 || self.input.len() + n > REQUEST {
                return Ok(false);
            }
            self.input.extend_from_slice(&buf[..n]);
            if !self.input.contains(&b'\n') {
                return Ok(true);
            }
            // Never hold the publication lock during filtering or serialization.
            let Some(sample) = state.lock().unwrap().clone() else {
                return Ok(false);
            };
            self.output = serde_json::to_vec(&sample.answer(&self.input, uid()))?;
            if self.output.len() > RESPONSE {
                return Ok(false);
            }
        }
        let guard = state.lock().unwrap();
        if guard.is_none() {
            return Ok(false);
        }
        let n = self.socket.write(&self.output[self.sent..])?;
        self.sent += n;
        Ok(n > 0 && self.sent < self.output.len())
    }
}

fn watch(fd: &impl AsRawFd, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd: fd.as_raw_fd(),
        events,
        revents: 0,
    }
}

// Fixed number of nonblocking sockets, no periodic wakeups without clients.
// No snapshot references are kept across poll calls, even for stalled readers.
fn serve(listener: UnixListener, stop: UnixStream, state: Shared) {
    let mut clients: Vec<Client> = Vec::with_capacity(MAX_CLIENTS);
    let mut fds = Vec::with_capacity(MAX_CLIENTS + 2);
    loop {
        fds.clear();
        fds.push(watch(&stop, libc::POLLIN));
        fds.push(watch(&listener, libc::POLLIN));
        let mut timeout = -1;
        for client in &clients {
            fds.push(watch(
                &client.socket,
                if client.output.is_empty() {
                    libc::POLLIN
                } else {
                    libc::POLLOUT
                },
            ));
            let remaining = client
                .deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i32;
            if timeout < 0 || timeout > remaining {
                timeout = remaining;
            }
        }
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if fds[0].revents != 0 {
            return;
        }
        for i in (0..clients.len()).rev() {
            let client = &mut clients[i];
            let expired = Instant::now() >= client.deadline;
            if expired
                || (fds[i + 2].revents != 0
                    && !client
                        .advance(&state)
                        .unwrap_or_else(|e| e.kind() == io::ErrorKind::WouldBlock))
            {
                clients.swap_remove(i);
            }
        }
        if fds[1].revents != 0
            && let Ok((socket, _)) = listener.accept()
            && clients.len() < MAX_CLIENTS
            && check_peer(&socket).is_ok()
            && socket.set_nonblocking(true).is_ok()
        {
            clients.push(Client {
                socket,
                deadline: Instant::now() + TIMEOUT,
                input: Vec::new(),
                output: Vec::new(),
                sent: 0,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_endpoint_excludes_duplicates_and_revokes_old_connections() {
        let dir = PathBuf::from(format!(
            "/private/tmp/pulse-ipc-test-{}",
            std::process::id()
        ));
        let server = Server::bind(&dir).unwrap();
        let path = server.path.clone();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(Server::bind(&dir).is_err());
        let mut slow = UnixStream::connect(&path).unwrap();
        slow.set_read_timeout(Some(TIMEOUT)).unwrap();
        slow.write_all(b"{").unwrap();
        assert_eq!(
            exchange(&path, "get_overview", &json!({})).unwrap()["status"],
            "warming_up"
        );
        server.publish(None, Duration::from_secs(1), true, false);
        assert_eq!(
            exchange(&path, "get_overview", &json!({})).unwrap()["status"],
            "paused"
        );
        drop(server);
        assert!(!path.exists());
        let mut b = [0; 1];
        let result = slow.read(&mut b);
        assert!(
            matches!(result, Ok(0))
                || result.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionReset)
        );
        drop(UnixListener::bind(&path).unwrap());
        drop(Server::bind(&dir).unwrap());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Server::bind(&dir).is_err());
        fs::remove_dir(dir).unwrap();
    }
}
