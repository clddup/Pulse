use crate::context::{Context, Sources};
use crate::query::{Call, State};
use pulse_core::{Monitor, Subscription, roles::Labels};
use serde_json::{Value, json};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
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
// vmmap can exceed the usual 1.5 s worker budget even for a small process.
const MEMORY_TIMEOUT: Duration = Duration::from_secs(5);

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
pub fn request(name: &str, arguments: &Value, client: &str) -> io::Result<Value> {
    let dir = directory();
    private(&dir)?;
    exchange(&dir.join("mcp.sock"), name, arguments, client)
}
fn exchange(path: &Path, name: &str, arguments: &Value, client: &str) -> io::Result<Value> {
    let mut bytes =
        serde_json::to_vec(&json!({"name":name,"arguments":arguments,"client":client}))?;
    if bytes.len() >= REQUEST {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    bytes.push(b'\n');
    let mut socket = UnixStream::connect(path)?;
    check_peer(&socket)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.write_all(&bytes)?;
    let deadline = Instant::now()
        + if name == "get_memory_breakdown" {
            MEMORY_TIMEOUT
        } else {
            TIMEOUT
        };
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
    _subscription: Option<Subscription>,
    state: Arc<Mutex<Option<State>>>,
    _stop: UnixStream,
}
impl Server {
    pub fn start(monitor: &Monitor, roles: Labels, sources: Sources) -> io::Result<Self> {
        Self::bind(&directory(), Some(sources), Some((monitor, roles)))
    }
    fn bind(
        dir: &Path,
        sources: Option<Sources>,
        feed: Option<(&Monitor, Labels)>,
    ) -> io::Result<Self> {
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
        let state = Arc::new(Mutex::new(Some(State {
            ctx: Arc::new(Context {
                sources,
                ..Default::default()
            }),
            roles: feed
                .as_ref()
                .map(|(_, roles)| roles.clone())
                .unwrap_or_default(),
            ..Default::default()
        })));
        // Subscribe before accepting requests, including when already paused.
        let subscription = feed.map(|(monitor, _)| {
            let shared = state.clone();
            let user = uid();
            monitor.subscribe(move |reading| {
                if let Some(state) = shared.lock().unwrap().as_mut() {
                    state.observe(reading, user);
                }
            })
        });
        let server = Self {
            path,
            _lock: lock,
            _subscription: subscription,
            state,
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
}
impl Drop for Server {
    fn drop(&mut self) {
        // Revoke pending calls before unlinking. Closing _stop also wakes idle poll.
        if let Some(s) = self.state.lock().unwrap().take() {
            s.ctx.revoke();
        }
        let _ = fs::remove_file(&self.path);
    }
}

struct Client {
    socket: UnixStream,
    deadline: Instant,
    input: Vec<u8>,
    output: Vec<u8>,
    sent: usize,
    ctx: std::sync::Weak<Context>,
    pending: Option<(UnixStream, mpsc::Receiver<Vec<u8>>)>,
}

type Shared = Arc<Mutex<Option<State>>>;
impl Client {
    fn advance(&mut self, state: &Shared, workers: &Arc<AtomicUsize>) -> io::Result<bool> {
        if let Some((_, rx)) = self.pending.take() {
            let Ok(result) = rx.try_recv() else {
                return Ok(false);
            };
            self.output = result;
        } else if self.output.is_empty() {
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
            self.ctx = Arc::downgrade(&sample.ctx);
            let Ok(call) = serde_json::from_slice::<Call>(&self.input) else {
                self.output = br#"{"error":"invalid_arguments"}"#.to_vec();
                return Ok(true);
            };
            let deadline = if call.name == "get_memory_breakdown" {
                self.deadline + (MEMORY_TIMEOUT - TIMEOUT) - Duration::from_millis(500)
            } else {
                (Instant::now() + Duration::from_millis(1500)).min(self.deadline)
            };
            if let Some(src) = sample.ctx.sources
                && matches!(
                    call.name.as_str(),
                    "get_overview"
                        | "list_processes"
                        | "list_connections"
                        | "get_process"
                        | "get_memory_breakdown"
                        | "list_services"
                        | "list_startup_items"
                )
            {
                (src.on_query)(&crate::client_label(&call.client));
            }
            if !sample.paused && sample.slow(&call) {
                let (reader, mut wake) = UnixStream::pair()?;
                let (tx, rx) = mpsc::channel();
                if workers.load(Ordering::Acquire) >= 2 {
                    let result = sample.busy(call);
                    self.output = serde_json::to_vec(&result)?;
                } else {
                    let permit = Worker(workers.clone());
                    workers.fetch_add(1, Ordering::Release);
                    std::thread::Builder::new()
                        .name("pulse-query".into())
                        .spawn(move || {
                            let _permit = permit;
                            if !sample.ctx.active() {
                                return;
                            }
                            let value = sample.answer(call, uid(), deadline);
                            if sample.ctx.active()
                                && let Ok(out) = serde_json::to_vec(&value)
                            {
                                let _ = tx.send(out);
                                let _ = wake.write(&[1]);
                            }
                        })?;
                    self.pending = Some((reader, rx));
                    self.deadline = deadline;
                    return Ok(true);
                }
            } else {
                self.output = serde_json::to_vec(&sample.answer(call, uid(), deadline))?;
            }
        }
        let guard = state.lock().unwrap();
        if self.output.len() > RESPONSE
            || guard
                .as_ref()
                .is_none_or(|s| !self.ctx.ptr_eq(&Arc::downgrade(&s.ctx)))
        {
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

struct Worker(Arc<AtomicUsize>);
impl Drop for Worker {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

// Fixed number of nonblocking sockets, no periodic wakeups without clients.
// No snapshot references are kept across poll calls, even for stalled readers.
fn serve(listener: UnixListener, stop: UnixStream, state: Shared) {
    let workers = Arc::new(AtomicUsize::new(0));
    let mut clients: Vec<Client> = Vec::with_capacity(MAX_CLIENTS);
    let mut fds = Vec::with_capacity(MAX_CLIENTS + 2);
    loop {
        fds.clear();
        fds.push(watch(&stop, libc::POLLIN));
        fds.push(watch(&listener, libc::POLLIN));
        // Discard sensitive cached data even if the client never comes back.
        let Some(ctx) = state.lock().unwrap().as_ref().map(|s| s.ctx.clone()) else {
            return;
        };
        let mut timeout = ctx.expire().map_or(-1, |t| t.as_millis() as i32 + 1);
        drop(ctx);
        for client in &clients {
            fds.push(watch(
                client.pending.as_ref().map_or(&client.socket, |(fd, _)| fd),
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
            let mut expired = Instant::now() >= client.deadline;
            if expired && client.pending.take().is_some() {
                client.output = br#"{"status":"timeout"}"#.to_vec();
                client.deadline = Instant::now() + Duration::from_millis(50);
                expired = false;
            }
            if expired
                || (fds[i + 2].revents != 0
                    && !client
                        .advance(&state, &workers)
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
                ctx: Default::default(),
                pending: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_queries_dont_block_snapshots_and_cannot_outlive_consent() {
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let sources = Sources {
            user_name: |_| None,
            on_query: |label| assert_eq!(label, "test"),
            owned: |_| false,
            identity: |_, _| None,
            memory: |_, _, _, _| unreachable!(),
            connections: |_, _| unreachable!(),
            gpu: || None,
            counters: || unreachable!(),
            inventory: |_, _, active| {
                STARTED.fetch_add(1, Ordering::SeqCst);
                for _ in 0..100 {
                    if !active() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10))
                }
                Some(pulse_core::inventory::Inventory {
                    checked: vec!["private"],
                    ..Default::default()
                })
            },
        };
        let dir = PathBuf::from(format!(
            "/private/tmp/pulse-worker-test-{}",
            std::process::id()
        ));
        let server = Server::bind(&dir, Some(sources), None).unwrap();
        let path = server.path.clone();
        std::thread::scope(|scope| {
            let path = &path;
            let a = scope.spawn(|| exchange(path, "list_services", &json!({}), "test"));
            let b = scope.spawn(|| exchange(path, "list_startup_items", &json!({}), "test"));
            let start = Instant::now();
            while STARTED.load(Ordering::SeqCst) < 2 && start.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(STARTED.load(Ordering::SeqCst), 2);
            assert_eq!(
                exchange(path, "get_overview", &json!({}), "test").unwrap()["status"],
                "warming_up"
            );
            assert_eq!(
                exchange(path, "list_services", &json!({}), "test").unwrap()["status"],
                "busy"
            );
            assert_eq!(
                exchange(
                    path,
                    "get_memory_breakdown",
                    &json!({"process_ref":"3:3:m3"}),
                    "test"
                )
                .unwrap()["status"],
                "busy"
            );
            drop(server);
            for h in [a, b] {
                assert!(h.join().unwrap().is_err());
            }
        });
        assert!(!path.exists());
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn private_endpoint_excludes_duplicates_and_revokes_old_connections() {
        let dir = PathBuf::from(format!(
            "/private/tmp/pulse-ipc-test-{}",
            std::process::id()
        ));
        let server = Server::bind(&dir, None, None).unwrap();
        let path = server.path.clone();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(Server::bind(&dir, None, None).is_err());
        let mut slow = UnixStream::connect(&path).unwrap();
        slow.set_read_timeout(Some(TIMEOUT)).unwrap();
        slow.write_all(b"{").unwrap();
        assert_eq!(
            exchange(&path, "get_overview", &json!({}), "test").unwrap()["status"],
            "warming_up"
        );
        server.state.lock().unwrap().as_mut().unwrap().observe(
            &pulse_core::Reading {
                paused: true,
                ..pulse_core::Reading::default()
            },
            uid(),
        );
        assert_eq!(
            exchange(&path, "get_overview", &json!({}), "test").unwrap()["status"],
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
        drop(Server::bind(&dir, None, None).unwrap());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Server::bind(&dir, None, None).is_err());
        fs::remove_dir(dir).unwrap();
    }
}
