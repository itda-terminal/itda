//! OpenSSH owns authentication. SFTP v3 runs over a multiplexed OpenSSH channel.
use crate::{
    forward::{Control, Forward, Forwardings, Target},
    gpu,
    hosts::Host,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub struct Job(Arc<AtomicBool>);
impl Job {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.0.load(Ordering::Acquire), "Cancelled");
        Ok(())
    }
}
pub struct Session {
    pub host: Host,
    config: Option<std::path::PathBuf>,
    control: tempfile::TempDir,
    closed: AtomicBool,
    jobs: Mutex<Vec<Weak<AtomicBool>>>,
    forwards: Mutex<Forwardings>,
}
const SHARED: &[&str] = &[
    "-T",
    "-o",
    "RemoteCommand=none",
    "-o",
    "PermitLocalCommand=no",
    "-o",
    "ControlMaster=no",
    "-o",
    "BatchMode=yes",
    "-o",
    "ProxyCommand=false",
    "-o",
    "ProxyJump=none",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "ConnectTimeout=10",
];
impl Session {
    pub fn new(host: Host) -> Result<Arc<Self>> {
        Self::with_config(host, None)
    }
    pub fn with_config(host: Host, config: Option<std::path::PathBuf>) -> Result<Arc<Self>> {
        host.validate()?;
        Ok(Arc::new(Self {
            host,
            config,
            control: tempfile::Builder::new().prefix("itda-ssh-").tempdir()?,
            closed: AtomicBool::new(false),
            jobs: Mutex::new(vec![]),
            forwards: Mutex::new(Forwardings::default()),
        }))
    }
    fn base(&self) -> Vec<String> {
        let mut a = vec!["ssh".into()];
        if let Some(config) = &self.config {
            a.extend(["-F".into(), config.to_string_lossy().into()]);
        }
        a.extend(self.host.options());
        a.extend([
            "-S".into(),
            self.control.path().join("master").to_string_lossy().into(),
        ]);
        a
    }
    pub fn terminal_command(&self, reuse: bool) -> Vec<String> {
        let mut a = self.base();
        if reuse {
            a.extend(SHARED.iter().map(|s| s.to_string()));
        } else {
            a.extend(
                [
                    "-o",
                    "ControlMaster=yes",
                    "-o",
                    "ControlPersist=60",
                    "-o",
                    "ServerAliveInterval=20",
                    "-o",
                    "ServerAliveCountMax=3",
                    "-o",
                    "ConnectTimeout=15",
                ]
                .map(str::to_string),
            );
        }
        a.extend(["-tt".into(), "--".into(), self.host.destination.clone()]);
        a
    }
    fn shared(&self) -> Vec<String> {
        let mut a = self.base();
        a.extend(SHARED.iter().map(|s| s.to_string()));
        a
    }
    pub fn job(&self) -> Job {
        let j = Job::default();
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|w| w.strong_count() > 0);
        jobs.push(Arc::downgrade(&j.0));
        if self.closed.load(Ordering::Acquire) {
            j.cancel();
        }
        j
    }
    pub fn ready(&self) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let mut a = self.base();
        a.extend([
            "-O".into(),
            "check".into(),
            "--".into(),
            self.host.destination.clone(),
        ]);
        output(&a, &self.job(), Duration::from_secs(2), 4096).is_ok()
    }
    pub fn sftp(&self, job: Job) -> Result<Sftp> {
        job.check()?;
        ensure!(!self.closed.load(Ordering::Acquire), "Workspace is closed");
        let mut a = self.shared();
        a.extend([
            "-s".into(),
            "--".into(),
            self.host.destination.clone(),
            "sftp".into(),
        ]);
        Sftp::connect(&a, job)
    }
    pub fn gpus(&self, job: &Job) -> Result<Vec<gpu::Gpu>> {
        let mut a = self.shared();
        a.extend([
            "-n".into(),
            "--".into(),
            self.host.destination.clone(),
            gpu::QUERY.into(),
        ]);
        let text = output(&a, job, Duration::from_secs(8), 131072).with_context(|| {
            format!("GPU status query (nvidia-smi) failed on {}", self.host.name)
        })?;
        if text.to_lowercase().contains("no devices were found") {
            return Ok(vec![]);
        }
        gpu::parse(&text)
    }
    fn forward_command(&self, entry: &Forward, enable: bool) -> Vec<String> {
        // The socket already identifies the authenticated host, user and jump path.
        // Exclude ssh_config here: its Local/RemoteForward entries must not be
        // replayed or cancelled as a side effect of managing one application port.
        vec![
            "ssh".into(),
            "-F".into(),
            "/dev/null".into(),
            "-S".into(),
            self.control.path().join("master").to_string_lossy().into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            "ProxyCommand=false".into(),
            "-o".into(),
            "ExitOnForwardFailure=yes".into(),
            "-O".into(),
            if enable { "forward" } else { "cancel" }.into(),
            "-L".into(),
            entry.specification(),
            "--".into(),
            self.host.destination.clone(),
        ]
    }
    pub fn forwards(&self) -> Vec<Forward> {
        self.forwards.lock().unwrap().list()
    }
    pub fn open_forward(&self, target: Target, job: &Job) -> Result<Forward> {
        let mut forwards = self.forwards.lock().unwrap();
        job.check()?;
        ensure!(
            self.ready(),
            "SSH is disconnected. Authenticate or reconnect first."
        );
        forwards.open(self, target, job)
    }
    pub fn stop_forward(&self, target: Target, job: &Job) -> Result<()> {
        self.forwards.lock().unwrap().stop(self, target, job)
    }
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        for w in self.jobs.lock().unwrap().iter() {
            if let Some(j) = w.upgrade() {
                j.store(true, Ordering::Release);
            }
        }
        // Wait for an in-flight setup to finish its cleanup before exiting master.
        let mut forwards = self.forwards.lock().unwrap();
        let mut a = self.base();
        a.extend([
            "-O".into(),
            "exit".into(),
            "--".into(),
            self.host.destination.clone(),
        ]);
        let _ = output(&a, &Job::default(), Duration::from_secs(2), 4096);
        forwards.clear();
    }
}
impl Control for Session {
    fn allocate(&self) -> Result<u16> {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0))
            .context("Cannot allocate a local port")?;
        Ok(socket.local_addr()?.port())
    }
    fn forward(&self, entry: &Forward, enable: bool, job: &Job) -> Result<()> {
        let (_, diagnostic) = output_report(
            &self.forward_command(entry, enable),
            job,
            Duration::from_secs(3),
            4096,
        )?;
        if enable {
            Ok(())
        } else {
            check_cancel_reply(&diagnostic)
        }
    }
}
fn check_cancel_reply(diagnostic: &str) -> Result<()> {
    // OpenSSH's mux cancel command can report failure on stderr and exit 0.
    // An already-absent forward is the only failure that is safe to ignore.
    if (diagnostic.contains("forward request failed")
        || diagnostic.contains("forwarding request failed"))
        && !diagnostic.contains("forwarding request failed: port not forwarded")
    {
        bail!("{diagnostic}");
    }
    Ok(())
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

fn nonblocking(fd: i32) -> Result<()> {
    // SAFETY: descriptors belong to live ChildStdin/ChildStdout handles.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        ensure!(flags >= 0, "Cannot inspect pipe");
        ensure!(
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0,
            "Cannot configure pipe"
        );
    }
    Ok(())
}
fn wait_io(fd: i32, event: i16, job: &Job, deadline: Instant) -> Result<()> {
    loop {
        job.check()?;
        ensure!(Instant::now() < deadline, "Remote operation timed out");
        let mut p = libc::pollfd {
            fd,
            events: event,
            revents: 0,
        };
        // SAFETY: poll receives one initialized descriptor and a bounded timeout.
        let rc = unsafe { libc::poll(&mut p, 1, 100) };
        if rc > 0 {
            return Ok(());
        }
        if rc < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            bail!("Pipe polling failed");
        }
    }
}
struct Process {
    child: Child,
    input: Option<ChildStdin>,
    out: ChildStdout,
    err: File,
    job: Job,
    timeout: Duration,
}
impl Process {
    fn spawn(argv: &[String], job: Job) -> Result<Self> {
        job.check()?;
        ensure!(!argv.is_empty(), "Missing command");
        let err = tempfile::tempfile()?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(err.try_clone()?))
            .spawn()
            .context("Cannot start OpenSSH")?;
        let input = child.stdin.take();
        let out = child.stdout.take().context("Missing stdout")?;
        let p = Self {
            child,
            input,
            out,
            err,
            job,
            timeout: Duration::from_secs(30),
        };
        nonblocking(p.out.as_raw_fd())?;
        nonblocking(p.input.as_ref().unwrap().as_raw_fd())?;
        p.job.check()?;
        Ok(p)
    }
    fn error(&mut self) -> String {
        use std::io::{Seek, SeekFrom};
        let _ = self.err.seek(SeekFrom::Start(0));
        let mut b = Vec::new();
        let _ = Read::by_ref(&mut self.err).take(16384).read_to_end(&mut b);
        String::from_utf8_lossy(&b).trim().into()
    }
    fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        let until = Instant::now() + self.timeout;
        let pipe = self.input.as_mut().context("Closed pipe")?;
        while !bytes.is_empty() {
            wait_io(pipe.as_raw_fd(), libc::POLLOUT, &self.job, until)?;
            match pipe.write(bytes) {
                Ok(0) => bail!("OpenSSH input closed"),
                Ok(n) => bytes = &bytes[n..],
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn read_exact(&mut self, mut bytes: &mut [u8]) -> Result<()> {
        let until = Instant::now() + self.timeout;
        while !bytes.is_empty() {
            wait_io(self.out.as_raw_fd(), libc::POLLIN, &self.job, until)?;
            match self.out.read(bytes) {
                Ok(0) => bail!("SFTP channel closed: {}", self.error()),
                Ok(n) => bytes = &mut bytes[n..],
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn output(argv: &[String], job: &Job, timeout: Duration, limit: usize) -> Result<String> {
    output_report(argv, job, timeout, limit).map(|(text, _)| text)
}
fn output_report(
    argv: &[String],
    job: &Job,
    timeout: Duration,
    limit: usize,
) -> Result<(String, String)> {
    let mut p = Process::spawn(argv, job.clone())?;
    p.input.take();
    let mut bytes = Vec::new();
    let until = Instant::now() + timeout;
    let mut buf = [0; 8192];
    loop {
        wait_io(p.out.as_raw_fd(), libc::POLLIN, job, until)?;
        match p.out.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                ensure!(bytes.len() + n <= limit, "Remote response is too large");
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    loop {
        job.check()?;
        if let Some(s) = p.child.try_wait()? {
            if !s.success() {
                // Tools such as nvidia-smi can put their failure explanation on
                // stdout. Retain both streams instead of showing only a number.
                let stderr = p.error();
                let stdout = String::from_utf8_lossy(&bytes);
                let mut detail = format!("Remote command exited with {s}");
                for message in [stderr.trim(), stdout.trim()] {
                    if !message.is_empty() {
                        detail.push('\n');
                        detail.extend(message.chars().take(8192));
                        if message.chars().count() > 8192 {
                            detail.push_str("\n[Diagnostic output truncated]");
                        }
                    }
                }
                bail!("{detail}");
            }
            break;
        }
        ensure!(Instant::now() < until, "Remote command timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok((
        String::from_utf8(bytes).context("Remote response is not UTF-8")?,
        p.error(),
    ))
}

#[derive(Clone, Debug, Default)]
pub struct Attrs {
    pub size: Option<u64>,
    pub permissions: Option<u32>,
    pub mtime: Option<u32>,
}
impl Attrs {
    pub fn is_dir(&self) -> bool {
        self.permissions.is_some_and(|p| p & 0o170000 == 0o040000)
    }
    pub fn is_file(&self) -> bool {
        self.permissions.is_some_and(|p| p & 0o170000 == 0o100000)
    }
}
#[derive(Clone, Debug)]
pub struct RemoteFile {
    pub name: String,
    pub path: String,
    pub attrs: Attrs,
}
#[derive(Clone, Debug)]
pub struct UploadFile {
    pub local: std::path::PathBuf,
    pub remote: String,
    pub name: String,
    pub replace: bool,
}
#[derive(Clone, Debug)]
pub struct UploadPlan {
    pub directory: String,
    pub files: Vec<UploadFile>,
}
struct Packet {
    data: Vec<u8>,
    pos: usize,
}
impl Packet {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        ensure!(n <= self.data.len() - self.pos, "Truncated SFTP packet");
        let p = self.pos;
        self.pos += n;
        Ok(&self.data[p..p + n])
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    fn bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }
    fn string(&mut self) -> Result<String> {
        String::from_utf8(self.bytes()?).context("Remote filename is not UTF-8")
    }
    fn attrs(&mut self) -> Result<Attrs> {
        let flags = self.u32()?;
        ensure!(flags & !0x8000000f == 0, "Unsupported SFTP attributes");
        let size = if flags & 1 != 0 {
            Some(self.u64()?)
        } else {
            None
        };
        if flags & 2 != 0 {
            self.take(8)?;
        }
        let permissions = if flags & 4 != 0 {
            Some(self.u32()?)
        } else {
            None
        };
        let mtime = if flags & 8 != 0 {
            self.u32()?;
            Some(self.u32()?)
        } else {
            None
        };
        if flags & 0x80000000 != 0 {
            let n = self.u32()?;
            ensure!(n < 4096, "Too many attributes");
            for _ in 0..n {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(Attrs {
            size,
            permissions,
            mtime,
        })
    }
    fn status(&mut self) -> Result<u32> {
        let code = self.u32()?;
        let msg = self.string()?;
        ensure!(code <= 1, "SFTP error {code}: {msg}");
        Ok(code)
    }
}
fn string(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s);
}
fn path_arg(path: &str) -> Result<Vec<u8>> {
    ensure!(
        !path.contains('\0') && path.len() <= 1024 * 1024,
        "Invalid remote path"
    );
    let mut v = vec![];
    string(&mut v, path.as_bytes());
    Ok(v)
}
pub struct Sftp {
    process: Process,
    id: u32,
    argv: Vec<String>,
    posix_rename: bool,
}
impl Sftp {
    pub fn connect(argv: &[String], job: Job) -> Result<Self> {
        Self::connect_timeout(argv, job, Duration::from_secs(30))
    }
    fn connect_timeout(argv: &[String], job: Job, timeout: Duration) -> Result<Self> {
        let mut process = Process::spawn(argv, job)?;
        process.timeout = timeout;
        let mut s = Self {
            process,
            id: 0,
            argv: argv.to_vec(),
            posix_rename: false,
        };
        s.send(&[1, 0, 0, 0, 3])?;
        let mut p = s.receive()?;
        ensure!(
            p.byte()? == 2 && p.u32()? == 3,
            "Server must support SFTP v3"
        );
        while p.pos < p.data.len() {
            let name = p.bytes()?;
            let version = p.bytes()?;
            if name == b"posix-rename@openssh.com" && version == b"1" {
                s.posix_rename = true;
            }
        }
        Ok(s)
    }
    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.process.write(&(data.len() as u32).to_be_bytes())?;
        self.process.write(data)
    }
    fn receive(&mut self) -> Result<Packet> {
        let mut len = [0; 4];
        self.process.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        ensure!(
            (1..=4 * 1024 * 1024).contains(&n),
            "Invalid SFTP packet size"
        );
        let mut data = vec![0; n];
        self.process.read_exact(&mut data)?;
        Ok(Packet { data, pos: 0 })
    }
    fn request(&mut self, kind: u8, payload: Vec<u8>) -> Result<(u8, Packet)> {
        self.id = self.id.wrapping_add(1);
        let mut data = vec![kind];
        data.extend_from_slice(&self.id.to_be_bytes());
        data.extend(payload);
        self.send(&data)?;
        let mut p = self.receive()?;
        let kind = p.byte()?;
        ensure!(p.u32()? == self.id, "Unexpected SFTP response ID");
        Ok((kind, p))
    }
    fn expect(&mut self, kind: u8, payload: Vec<u8>, expected: u8) -> Result<Packet> {
        let (k, mut p) = self.request(kind, payload)?;
        if k == 101 {
            p.status()?;
            bail!("Unexpected end of remote file");
        }
        ensure!(k == expected, "Unexpected SFTP packet type {k}");
        Ok(p)
    }
    pub fn normalize(&mut self, path: &str) -> Result<String> {
        let mut p = self.expect(16, path_arg(path)?, 104)?;
        ensure!(p.u32()? == 1, "Invalid canonical path");
        p.string()
    }
    pub fn stat(&mut self, path: &str) -> Result<Attrs> {
        self.expect(17, path_arg(path)?, 105)?.attrs()
    }
    pub fn lstat(&mut self, path: &str) -> Result<Option<Attrs>> {
        let (kind, mut p) = self.request(7, path_arg(path)?)?;
        if kind == 101 {
            let code = p.u32()?;
            let message = p.string()?;
            if code == 2 {
                return Ok(None);
            }
            bail!("SFTP error {code}: {message}");
        }
        ensure!(kind == 105, "Invalid file attributes response");
        Ok(Some(p.attrs()?))
    }
    fn ok(&mut self, kind: u8, payload: Vec<u8>) -> Result<()> {
        let (kind, mut p) = self.request(kind, payload)?;
        ensure!(kind == 101 && p.status()? == 0, "Invalid SFTP status");
        Ok(())
    }
    pub fn inspect(&mut self, path: &str) -> Result<RemoteFile> {
        let path = self.normalize(path)?;
        let attrs = self.stat(&path)?;
        Ok(RemoteFile {
            name: path.rsplit('/').next().unwrap_or(&path).into(),
            path,
            attrs,
        })
    }
    fn close_handle(&mut self, handle: &[u8]) -> Result<()> {
        let mut a = vec![];
        string(&mut a, handle);
        let (k, mut p) = self.request(4, a)?;
        ensure!(k == 101 && p.status()? == 0, "Cannot close remote handle");
        Ok(())
    }
    pub fn list(&mut self, path: &str) -> Result<(String, Vec<RemoteFile>)> {
        let path = self.normalize(path)?;
        let h = self.expect(11, path_arg(&path)?, 102)?.bytes()?;
        let mut files = vec![];
        loop {
            let mut a = vec![];
            string(&mut a, &h);
            let (k, mut p) = self.request(12, a)?;
            if k == 101 {
                ensure!(p.status()? == 1, "Unexpected directory status");
                break;
            }
            ensure!(k == 104, "Invalid directory response");
            let n = p.u32()? as usize;
            ensure!(
                n <= 100000 && files.len() + n <= 100000,
                "Directory has too many entries"
            );
            for _ in 0..n {
                let name = p.string()?;
                p.bytes()?;
                let attrs = p.attrs()?;
                if name == "." || name == ".." {
                    continue;
                }
                ensure!(
                    !name.is_empty() && !name.contains(['/', '\0']),
                    "Invalid filename from server"
                );
                files.push(RemoteFile {
                    path: format!("{}/{}", path.trim_end_matches('/'), name),
                    name,
                    attrs,
                });
            }
        }
        self.close_handle(&h)?;
        files.sort_by_key(|f| (!f.attrs.is_dir(), f.name.to_lowercase()));
        Ok((path, files))
    }
    pub fn download(
        &mut self,
        remote: &str,
        destination: &Path,
        limit: Option<u64>,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        let before = self.stat(remote)?;
        ensure!(before.is_file(), "Only regular files can be downloaded");
        let size = before.size.context("Server did not report file size")?;
        ensure!(
            limit.is_none_or(|l| size <= l),
            "File exceeds the preview limit; use Download instead"
        );
        let mut a = path_arg(remote)?;
        a.extend_from_slice(&1u32.to_be_bytes());
        a.extend_from_slice(&0u32.to_be_bytes());
        let handle = self.expect(3, a, 102)?.bytes()?;
        let mut temp = tempfile::NamedTempFile::new_in(
            destination.parent().context("Missing destination folder")?,
        )?;
        let mut offset = 0u64;
        loop {
            self.process.job.check()?;
            let mut a = vec![];
            string(&mut a, &handle);
            a.extend_from_slice(&offset.to_be_bytes());
            a.extend_from_slice(&65536u32.to_be_bytes());
            let (k, mut p) = self.request(5, a)?;
            if k == 101 {
                ensure!(p.status()? == 1, "Unexpected read status");
                break;
            }
            ensure!(k == 103, "Invalid read response");
            let data = p.bytes()?;
            ensure!(
                !data.is_empty() && data.len() <= 65536,
                "Invalid read length"
            );
            offset += data.len() as u64;
            ensure!(
                offset <= size && limit.is_none_or(|l| offset <= l),
                "Remote file grew during transfer; retry when writing finishes"
            );
            temp.write_all(&data)?;
            progress(offset, size);
        }
        self.close_handle(&handle)?;
        let after = self.stat(remote)?;
        ensure!(
            offset == size && after.size == before.size && after.mtime == before.mtime,
            "Remote file changed during transfer; retry when writing finishes"
        );
        self.process.job.check()?;
        temp.as_file().sync_all()?;
        temp.persist(destination).context("Cannot save download")?;
        Ok(())
    }
    pub fn plan_upload(
        &mut self,
        sources: &[std::path::PathBuf],
        directory: &str,
    ) -> Result<UploadPlan> {
        ensure!(!sources.is_empty(), "Choose at least one local file");
        let directory = self.inspect(directory)?;
        ensure!(
            directory.attrs.is_dir(),
            "Upload destination must be a remote folder"
        );
        let mut names = std::collections::HashSet::new();
        let mut files = vec![];
        for source in sources {
            let name = source
                .file_name()
                .and_then(|n| n.to_str())
                .context("Upload filenames must be valid UTF-8")?;
            ensure!(
                names.insert(name.to_owned()),
                "More than one selected file is named {name}; upload them separately"
            );
            ensure!(
                std::fs::metadata(source)
                    .with_context(|| format!("Cannot read {}", source.display()))?
                    .is_file(),
                "{} is not a regular file; folder uploads are not supported",
                source.display()
            );
            let remote = format!("{}/{}", directory.path.trim_end_matches('/'), name);
            let existing = self.lstat(&remote)?;
            if let Some(attrs) = &existing {
                ensure!(
                    attrs.is_file(),
                    "Cannot replace a folder or symbolic link: {remote}"
                );
                ensure!(
                    self.posix_rename,
                    "A file exists at {remote}, and this server does not support atomic replacement; rename the local file first"
                );
            }
            files.push(UploadFile {
                local: source.clone(),
                remote,
                name: name.into(),
                replace: existing.is_some(),
            });
        }
        Ok(UploadPlan {
            directory: directory.path,
            files,
        })
    }
    pub fn upload(
        &mut self,
        source: &Path,
        remote: &str,
        replace: bool,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        self.process.job.check()?;
        ensure!(
            std::fs::metadata(source)?.is_file(),
            "Only regular files can be uploaded"
        );
        let mut input = File::open(source).context("Cannot open local file")?;
        let before = input.metadata()?;
        ensure!(before.is_file(), "Only regular files can be uploaded");
        let size = before.len();
        path_arg(remote)?;
        ensure!(
            remote
                .rsplit('/')
                .next()
                .is_some_and(|s| !s.is_empty() && s != "." && s != ".."),
            "Missing destination filename"
        );
        let mut permissions = before.permissions().mode() & 0o777;
        if let Some(attrs) = self.lstat(remote)? {
            ensure!(replace, "A file already exists at {remote}");
            ensure!(
                attrs.is_file(),
                "Cannot replace a folder or symbolic link: {remote}"
            );
            ensure!(
                self.posix_rename,
                "This server does not support atomic replacement; upload with a different filename"
            );
            if let Some(mode) = attrs.permissions {
                permissions = mode & 0o777;
            }
        }
        let marker = tempfile::Builder::new()
            .prefix(".itda-upload-")
            .tempfile()?;
        let temporary = format!(
            "{}/{}",
            parent(remote).trim_end_matches('/'),
            marker.path().file_name().unwrap().to_string_lossy()
        );
        let mut args = path_arg(&temporary)?;
        args.extend_from_slice(&(2u32 | 8 | 32).to_be_bytes());
        args.extend_from_slice(&4u32.to_be_bytes());
        args.extend_from_slice(&0o600u32.to_be_bytes());
        let handle = self.expect(3, args, 102)
            .with_context(|| format!("Cannot create upload temporary file {temporary}; if the connection was interrupted, a partial file may remain there"))?
            .bytes()?;
        let mut publishing = false;
        let result = (|| {
            let mut offset = 0u64;
            let mut buffer = [0; 32768];
            progress(0, size);
            loop {
                self.process.job.check()?;
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                ensure!(
                    offset + count as u64 <= size,
                    "Local file grew during upload; retry when writing finishes"
                );
                let mut args = vec![];
                string(&mut args, &handle);
                args.extend_from_slice(&offset.to_be_bytes());
                string(&mut args, &buffer[..count]);
                self.ok(6, args)?;
                offset += count as u64;
                progress(offset, size);
            }
            let after = input.metadata()?;
            ensure!(
                offset == size && after.len() == size && after.modified()? == before.modified()?,
                "Local file changed during upload; retry when writing finishes"
            );
            let mut attributes = vec![];
            string(&mut attributes, &handle);
            attributes.extend_from_slice(&4u32.to_be_bytes());
            attributes.extend_from_slice(&permissions.to_be_bytes());
            self.ok(10, attributes)?;
            self.close_handle(&handle)?;
            self.process.job.check()?;
            let existing = self.lstat(remote)?;
            if let Some(attrs) = &existing {
                ensure!(replace, "A file already exists at {remote}");
                ensure!(
                    attrs.is_file(),
                    "Cannot replace a folder or symbolic link: {remote}"
                );
                ensure!(
                    self.posix_rename,
                    "This server does not support atomic replacement; upload with a different filename"
                );
            }
            let mut args = vec![];
            let kind = if existing.is_some() && replace {
                string(&mut args, b"posix-rename@openssh.com");
                200
            } else {
                18
            };
            string(&mut args, temporary.as_bytes());
            string(&mut args, remote.as_bytes());
            publishing = true;
            self.ok(kind, args)
                .context("Cannot publish uploaded file")?;
            Ok(())
        })();
        if let Err(error) = result {
            let error = if publishing {
                error.context(format!(
                    "Upload completion could not be confirmed; check {remote} before retrying"
                ))
            } else {
                error
            };
            let _ = self.process.child.kill();
            let _ = self.process.child.wait();
            let cleanup = (|| {
                let mut cleanup =
                    Self::connect_timeout(&self.argv, Job::default(), Duration::from_secs(2))?;
                if cleanup.lstat(&temporary)?.is_some() {
                    cleanup.ok(13, path_arg(&temporary)?)?;
                }
                Ok::<_, anyhow::Error>(())
            })();
            return match cleanup {
                Ok(()) => Err(error),
                Err(cleanup) => Err(error.context(format!(
                    "Temporary file may remain at {temporary}: {cleanup:#}"
                ))),
            };
        }
        Ok(())
    }
}
pub fn parent(path: &str) -> String {
    let s = path.trim_end_matches('/');
    match s.rsplit_once('/') {
        Some(("", _)) => "/".into(),
        Some((p, _)) => p.into(),
        None => ".".into(),
    }
}
pub fn display_size(n: Option<u64>) -> String {
    match n {
        None => "—".into(),
        Some(n) if n < 1024 => format!("{n} B"),
        Some(n) if n < 1024 * 1024 => format!("{:.1} KiB", n as f64 / 1024.),
        Some(n) => format!("{:.1} MiB", n as f64 / 1048576.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent SFTP test server; the application has no Python dependency.
    fn sftp_fixture_command(root: &Path) -> Vec<String> {
        vec![
            "/usr/bin/python3".into(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/sftp_server.py")
                .to_string_lossy()
                .into_owned(),
            root.to_string_lossy().into_owned(),
        ]
    }
    #[test]
    fn failed_command_preserves_stdout_diagnostics_and_exit_status() {
        let args = [
            "sh",
            "-c",
            "printf '%s\\n' 'Failed to initialize NVML: Driver/library version mismatch'; exit 18",
        ]
        .map(str::to_string);
        let error = output(&args, &Job::default(), Duration::from_secs(2), 4096)
            .unwrap_err()
            .to_string();
        assert!(error.contains("exit status: 18"));
        assert!(error.contains("Failed to initialize NVML: Driver/library version mismatch"));
    }
    #[test]
    fn failed_command_preserves_both_streams_with_bounded_diagnostics() {
        let args = [
            "sh",
            "-c",
            "printf '%s\\n' 'warning on stderr' >&2; printf '%s\\n' \"$1\"; exit 4",
            "fixture",
            &"x".repeat(12000),
        ]
        .map(str::to_string);
        let error = output(&args, &Job::default(), Duration::from_secs(2), 16384)
            .unwrap_err()
            .to_string();
        assert!(error.contains("exit status: 4"));
        assert!(error.contains("warning on stderr"));
        assert!(error.contains(&"x".repeat(100)));
        assert!(error.ends_with("[Diagnostic output truncated]"));
        assert!(error.len() < 8500);
    }
    #[test]
    fn mux_forward_uses_only_its_socket_and_explicit_loopback_listener() -> Result<()> {
        let config = tempfile::NamedTempFile::new()?;
        std::fs::write(
            config.path(),
            "Host lab\n  HostName 192.0.2.1\n  LocalForward 4444 localhost:4444\n  RemoteForward 5555 localhost:5555\n  ProxyJump jump-host\n  RemoteCommand tmux\n",
        )?;
        let s = Session::with_config(Host::new("lab", "lab"), Some(config.path().into()))?;
        let entry = Forward {
            target: Target::new("[::1]", 8080).unwrap(),
            local_port: 18080,
            active: true,
        };
        for enable in [true, false] {
            let args = s.forward_command(&entry, enable);
            let result = Command::new("ssh").arg("-G").args(&args[1..]).output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let settings = String::from_utf8(result.stdout)?;
            let local: Vec<_> = settings
                .lines()
                .filter(|l| l.starts_with("localforward "))
                .map(|l| l.replace("[127.0.0.1]", "127.0.0.1"))
                .collect();
            assert_eq!(local, ["localforward 127.0.0.1:18080 [::1]:8080"]);
            assert!(!settings.contains("remoteforward "));
            assert!(!settings.contains("proxyjump "));
            assert!(!settings.contains("remotecommand tmux"));
            assert!(settings.contains("batchmode yes\n"));
            assert!(settings.contains("clearallforwardings no\n"));
            assert!(settings.contains(&format!(
                "controlpath {}\n",
                s.control.path().join("master").display()
            )));
            assert!(
                args.windows(2)
                    .any(|p| p == ["-O", if enable { "forward" } else { "cancel" }])
            );
        }
        // A missing control master must fail; it must not authenticate a fresh SSH connection.
        let begin = Instant::now();
        assert!(
            output(
                &s.forward_command(&entry, true),
                &Job::default(),
                Duration::from_secs(2),
                4096
            )
            .is_err()
        );
        assert!(begin.elapsed() < Duration::from_secs(2));
        Ok(())
    }
    #[test]
    fn mux_cancel_checks_stderr_even_when_openssh_exits_zero() -> Result<()> {
        for (diagnostic, success) in [
            ("", true),
            (
                "mux_client_forward: forwarding request failed: port not forwarded\nmuxclient: master cancel forward request failed",
                true,
            ),
            (
                "mux_client_forward: forwarding request failed: port not found\nmuxclient: master cancel forward request failed",
                false,
            ),
            (
                "Master refused forwarding request: Permission denied\nmuxclient: master cancel forward request failed",
                false,
            ),
        ] {
            let argv = [
                "sh",
                "-c",
                "printf '%s\\n' \"$1\" >&2",
                "fixture",
                diagnostic,
            ]
            .map(str::to_string);
            let (_, stderr) = output_report(&argv, &Job::default(), Duration::from_secs(2), 4096)?;
            assert_eq!(check_cancel_reply(&stderr).is_ok(), success, "{stderr}");
        }
        Ok(())
    }
    #[test]
    fn options_cannot_fallback_to_fresh_authentication() -> Result<()> {
        let s = Session::new(Host::new("lab", "lab"))?;
        let a = s.terminal_command(true);
        for option in [
            "BatchMode=yes",
            "ProxyCommand=false",
            "ProxyJump=none",
            "ControlMaster=no",
        ] {
            assert!(a.iter().any(|a| a == option));
        }
        assert!(
            s.terminal_command(false)
                .iter()
                .any(|a| a == "ControlMaster=yes")
        );
        Ok(())
    }
    #[test]
    fn malformed_packets_are_rejected() {
        let mut p = Packet {
            data: vec![0, 255, 255, 255],
            pos: 0,
        };
        assert!(p.bytes().is_err());
    }
    #[test]
    fn cancelled_stalled_channel_exits_promptly() -> Result<()> {
        let job = Job::default();
        let cancel = job.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            cancel.cancel();
        });
        let start = Instant::now();
        let result = Sftp::connect(
            &[
                "/usr/bin/python3".into(),
                "-c".into(),
                "import time; time.sleep(20)".into(),
            ],
            job,
        );
        worker.join().unwrap();
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
        Ok(())
    }
    #[test]
    fn oversized_protocol_packet_is_rejected_before_allocation() {
        let result=Sftp::connect(&["/usr/bin/python3".into(),"-c".into(),"import sys; sys.stdout.buffer.write(bytes([255,255,255,255])); sys.stdout.buffer.flush()".into()],Job::default());
        assert!(result.err().unwrap().to_string().contains("packet size"));
    }
    #[test]
    fn real_sftp_partial_cancellation_and_file_growth_preserve_destination() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("data.bin");
        std::fs::write(&source, vec![42u8; 200_000])?;
        let argv = sftp_fixture_command(root.path());
        let out = tempfile::tempdir()?;
        let dest = out.path().join("download");
        std::fs::write(&dest, b"existing")?;
        let job = Job::default();
        let mut s = Sftp::connect(&argv, job.clone())?;
        assert!(
            s.download("/data.bin", &dest, None, |_, _| job.cancel())
                .is_err()
        );
        assert_eq!(std::fs::read(&dest)?, b"existing");
        let mut s = Sftp::connect(&argv, Job::default())?;
        let mut grew = false;
        assert!(
            s.download("/data.bin", &dest, None, |_, _| {
                if !grew {
                    grew = true;
                    std::fs::OpenOptions::new()
                        .append(true)
                        .open(&source)
                        .unwrap()
                        .write_all(b"growing")
                        .unwrap();
                }
            })
            .is_err()
        );
        assert_eq!(std::fs::read(&dest)?, b"existing");
        assert_eq!(std::fs::read_dir(out.path())?.count(), 1);
        Ok(())
    }
    #[test]
    fn explicit_ssh_config_is_preserved_in_every_channel() -> Result<()> {
        let s = Session::with_config(
            Host::new("test", "test"),
            Some("/tmp/config with spaces".into()),
        )?;
        for args in [
            s.base(),
            s.terminal_command(false),
            s.terminal_command(true),
            s.shared(),
        ] {
            assert!(
                args.windows(2)
                    .any(|p| p == ["-F", "/tmp/config with spaces"])
            );
        }
        Ok(())
    }
    #[test]
    fn real_sftp_stdio_listing_and_atomic_download() -> Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("folder"))?;
        let content = b"binary\0payload\xff";
        std::fs::write(root.path().join("a b;$.png"), content)?;
        let cmd = sftp_fixture_command(root.path());
        let job = Job::default();
        let mut s = Sftp::connect(&cmd, job.clone())?;
        let (path, files) = s.list(".")?;
        assert_eq!(path, "/");
        assert_eq!(files[0].name, "folder");
        assert!(files[0].attrs.is_dir());
        assert_eq!(files[1].name, "a b;$.png");
        let out = tempfile::tempdir()?;
        let dest = out.path().join("out");
        std::fs::write(&dest, b"existing")?;
        assert!(s.download("/a b;$.png", &dest, Some(1), |_, _| {}).is_err());
        assert_eq!(std::fs::read(&dest)?, b"existing");
        s.download("/a b;$.png", &dest, None, |_, _| {})?;
        assert_eq!(std::fs::read(&dest)?, content);
        job.cancel();
        assert!(s.list("/").is_err());
        Ok(())
    }
    #[test]
    fn real_sftp_upload_roundtrip_replacement_and_empty_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let source = local.path().join("video.MOV");
        let content: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(&source, &content)?;
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o750))?;
        let name = "/영상 with spaces;$'\".MOV";
        let destination = root.path().join(&name[1..]);
        let mut s = Sftp::connect(&sftp_fixture_command(root.path()), Job::default())?;
        let mut seen = vec![];
        s.upload(&source, name, false, |done, total| {
            assert!(!destination.exists());
            seen.push((done, total));
        })?;
        assert_eq!(
            seen.last(),
            Some(&(content.len() as u64, content.len() as u64))
        );
        assert_eq!(std::fs::read(&destination)?, content);
        assert_eq!(
            std::fs::metadata(&destination)?.permissions().mode() & 0o777,
            0o750
        );
        let downloaded = local.path().join("roundtrip");
        s.download(name, &downloaded, None, |_, _| {})?;
        assert_eq!(std::fs::read(downloaded)?, content);
        std::fs::write(&source, b"replacement")?;
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600))?;
        assert!(s.upload(&source, name, false, |_, _| {}).is_err());
        assert_eq!(std::fs::read(&destination)?, content);
        s.upload(&source, name, true, |_, _| {
            assert_eq!(std::fs::read(&destination).unwrap(), content);
        })?;
        assert_eq!(std::fs::read(&destination)?, b"replacement");
        assert_eq!(
            std::fs::metadata(&destination)?.permissions().mode() & 0o777,
            0o750
        );
        std::fs::write(&source, b"")?;
        s.upload(&source, "/empty", false, |_, _| {})?;
        assert_eq!(std::fs::metadata(root.path().join("empty"))?.len(), 0);
        assert_eq!(std::fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }
    #[test]
    fn real_sftp_cancelled_and_changed_uploads_preserve_existing_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let source = local.path().join("video.MOV");
        let destination = root.path().join("video.MOV");
        std::fs::write(&destination, b"original")?;
        let argv = sftp_fixture_command(root.path());
        for cancel in [true, false] {
            std::fs::write(&source, vec![7; 200_000])?;
            let job = Job::default();
            let mut s = Sftp::connect(&argv, job.clone())?;
            let mut changed = false;
            assert!(
                s.upload(&source, "/video.MOV", true, |done, _| {
                    if done > 0 && !changed {
                        changed = true;
                        if cancel {
                            job.cancel();
                        } else {
                            std::fs::OpenOptions::new()
                                .append(true)
                                .open(&source)
                                .unwrap()
                                .write_all(b"growth")
                                .unwrap();
                        }
                    }
                })
                .is_err()
            );
            assert!(changed);
            assert_eq!(std::fs::read(&destination)?, b"original");
            assert_eq!(std::fs::read_dir(root.path())?.count(), 1);
        }
        Ok(())
    }
    #[test]
    fn real_sftp_upload_rejects_folders_symlinks_and_unsupported_replacement() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let source = local.path().join("source");
        std::fs::write(&source, b"data")?;
        std::fs::create_dir(root.path().join("folder"))?;
        std::fs::write(root.path().join("original"), b"original")?;
        std::os::unix::fs::symlink("original", root.path().join("link"))?;
        std::os::unix::fs::symlink("missing", root.path().join("dangling"))?;
        let mut argv = sftp_fixture_command(root.path());
        let mut s = Sftp::connect(&argv, Job::default())?;
        assert!(
            s.upload(local.path(), "/no-folder", false, |_, _| {})
                .is_err()
        );
        for name in ["/folder", "/link", "/dangling"] {
            assert!(s.upload(&source, name, true, |_, _| {}).is_err());
        }
        argv.push("--no-posix-rename".into());
        let mut s = Sftp::connect(&argv, Job::default())?;
        assert!(s.upload(&source, "/original", true, |_, _| {}).is_err());
        s.upload(&source, "/new", false, |_, _| {})?;
        assert_eq!(std::fs::read(root.path().join("original"))?, b"original");
        assert_eq!(std::fs::read(root.path().join("new"))?, b"data");
        assert_eq!(std::fs::read_dir(root.path())?.count(), 5);
        Ok(())
    }
    #[test]
    fn real_sftp_upload_does_not_replace_a_file_created_during_transfer() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = tempfile::NamedTempFile::new()?;
        std::fs::write(local.path(), vec![3; 100_000])?;
        let destination = root.path().join("race");
        let mut s = Sftp::connect(&sftp_fixture_command(root.path()), Job::default())?;
        assert!(
            s.upload(local.path(), "/race", false, |done, _| {
                if done > 0 {
                    std::fs::write(&destination, b"other writer").unwrap();
                }
            })
            .is_err()
        );
        assert_eq!(std::fs::read(destination)?, b"other writer");
        assert_eq!(std::fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }
    #[test]
    fn real_sftp_upload_plan_checks_the_whole_selection_without_writing() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let first = local.path().join("first.txt");
        let second = local.path().join("second.txt");
        std::fs::write(&first, b"first")?;
        std::fs::write(&second, b"second")?;
        std::fs::create_dir(root.path().join("outputs"))?;
        std::fs::write(root.path().join("outputs/first.txt"), b"original")?;
        let mut s = Sftp::connect(&sftp_fixture_command(root.path()), Job::default())?;
        let plan = s.plan_upload(&[first.clone(), second], "/outputs/.")?;
        assert_eq!(plan.directory, "/outputs");
        assert_eq!(plan.files.len(), 2);
        assert!(plan.files[0].replace);
        assert!(!plan.files[1].replace);
        assert_eq!(plan.files[1].remote, "/outputs/second.txt");
        assert!(s.plan_upload(&[], "/outputs").is_err());
        assert!(
            s.plan_upload(&[first.clone(), first.clone()], "/outputs")
                .is_err()
        );
        assert!(
            s.plan_upload(&[first.clone(), local.path().into()], "/outputs")
                .is_err()
        );
        assert!(s.plan_upload(&[first], "/outputs/first.txt").is_err());
        assert_eq!(std::fs::read_dir(root.path().join("outputs"))?.count(), 1);
        assert_eq!(
            std::fs::read(root.path().join("outputs/first.txt"))?,
            b"original"
        );
        Ok(())
    }
}
