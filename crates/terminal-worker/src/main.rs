use anyhow::{Result, ensure};
use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::PermissionsExt,
    },
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use terminal_protocol::{
    Control, DATA, Size, WorkerReply, WorkerRequest, codec, data_frame, json_frame, parse_json,
    tmux_name,
};
use tokio::{
    io::unix::AsyncFd,
    net::{UnixListener, UnixStream},
    process::Command,
    sync::Semaphore,
    time::timeout,
};
use tokio_util::codec::Framed;
use uuid::Uuid;

#[derive(Parser, Clone)]
struct Args {
    #[arg(long)]
    socket: PathBuf,
    #[arg(long)]
    tmux_socket: PathBuf,
    #[arg(long)]
    workspace: PathBuf,
    #[arg(long, default_value = "/bin/bash")]
    shell: PathBuf,
    #[arg(long)]
    server_uid: u32,
    #[arg(long, default_value_t = false)]
    local_development: bool,
}

type Wire = Framed<UnixStream, tokio_util::codec::LengthDelimitedCodec>;

fn tmux(args: &Args) -> Command {
    let mut cmd = Command::new("/usr/bin/tmux");
    cmd.arg("-f")
        .arg("/dev/null")
        .arg("-S")
        .arg(&args.tmux_socket)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .kill_on_drop(true);
    cmd
}

async fn list(args: &Args) -> Result<Vec<Uuid>> {
    let output = timeout(
        Duration::from_secs(3),
        tmux(args)
            .args(["list-sessions", "-F", "#{session_name}"])
            .output(),
    )
    .await??;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        ensure!(
            error.contains("no server running") || error.contains("No such file or directory"),
            "tmux unavailable"
        );
        return Ok(vec![]);
    }
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|s| {
            s.strip_prefix("sj-")
                .and_then(|id| Uuid::parse_str(id).ok())
        })
        .collect())
}

async fn create(args: &Args, id: Uuid) -> Result<()> {
    if !list(args).await?.contains(&id) {
        let status = timeout(
            Duration::from_secs(3),
            tmux(args)
                .args(["new-session", "-d", "-s", &tmux_name(id), "-c"])
                .arg(&args.workspace)
                .arg(&args.shell)
                .args([";", "set-option", "-g", "status", "off"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await??;
        ensure!(status.success(), "create failed");
    }
    Ok(())
}

async fn terminate(args: &Args, id: Uuid) -> Result<()> {
    if list(args).await?.contains(&id) {
        let status = timeout(
            Duration::from_secs(3),
            tmux(args)
                .args(["kill-session", "-t", &format!("={}", tmux_name(id))])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await??;
        ensure!(status.success(), "terminate failed");
    }
    Ok(())
}

fn resize(fd: &File, size: Size) -> Result<()> {
    let size = size.validate()?;
    let winsize = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    ensure!(
        unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &winsize) } == 0,
        "resize failed"
    );
    Ok(())
}

fn pty(size: Size) -> Result<(File, File)> {
    let mut master = -1;
    let mut slave = -1;
    let size = size.validate()?;
    let winsize = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // openpty returns two newly owned descriptors on success.
    ensure!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &winsize,
            )
        } == 0,
        "openpty failed"
    );
    let master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    for fd in [&master, &slave] {
        ensure!(
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
            "fcntl failed"
        );
    }
    ensure!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == 0,
        "fcntl failed"
    );
    Ok((master, slave))
}

async fn read_pty(fd: &AsyncFd<File>, buffer: &mut [u8]) -> std::io::Result<usize> {
    loop {
        let mut ready = fd.readable().await?;
        if let Ok(result) = ready.try_io(|inner| inner.get_ref().read(buffer)) {
            return result;
        }
    }
}

async fn write_pty(fd: &AsyncFd<File>, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        let mut ready = fd.writable().await?;
        if let Ok(result) = ready.try_io(|inner| inner.get_ref().write(data)) {
            let count = result?;
            if count == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            data = &data[count..];
        }
    }
    Ok(())
}

async fn attach(args: &Args, mut wire: Wire, id: Uuid, size: Size) -> Result<()> {
    ensure!(list(args).await?.contains(&id), "session unavailable");
    let (master, slave) = pty(size)?;
    // The owned File holds the same open descriptor until AsyncFd is dropped.
    let master = unsafe { AsyncFd::register(master) }?;
    let mut cmd = tmux(args);
    cmd.args(["attach-session", "-d", "-t", &format!("={}", tmux_name(id))])
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // The child lives in a new session with its own controlling terminal.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let mut terminal_exit = false;
    let result = async {
        timeout(Duration::from_secs(3), wire.send(json_frame(&WorkerReply::Ok)?)).await??;
        let mut buffer = [0u8; 8192];
        loop {
            tokio::select! {
                biased;
                incoming = wire.next() => match incoming {
                    Some(Ok(frame)) if frame.first() == Some(&DATA) => {
                        timeout(Duration::from_secs(2),write_pty(&master,&frame[1..])).await??;
                    }
                    Some(Ok(frame)) => match parse_json::<Control>(&frame)? {
                        Control::Resize { size } => resize(master.get_ref(),size)?,
                        _ => anyhow::bail!("unexpected control"),
                    },
                    _ => break,
                },
                result = read_pty(&master,&mut buffer) => {
                    match result {
                        Ok(0) | Err(_) => { terminal_exit = true; break; },
                        Ok(count) => timeout(Duration::from_secs(2),wire.send(data_frame(DATA,&buffer[..count]))).await??,
                    }
                },
                _ = child.wait() => { terminal_exit = true; break; },
            }
        }
        Ok::<_,anyhow::Error>(())
    }.await;
    if terminal_exit
        && let Ok(Ok(status)) = timeout(Duration::from_millis(250), child.wait()).await
        && status.success()
        && list(args).await.is_ok_and(|ids| !ids.contains(&id))
    {
        let _ = timeout(
            Duration::from_secs(1),
            wire.send(json_frame(&WorkerReply::Ended)?),
        )
        .await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
    result
}

async fn handle(args: Arc<Args>, stream: UnixStream) -> Result<()> {
    ensure!(stream.peer_cred()?.uid() == args.server_uid, "invalid peer");
    let mut wire = Framed::new(stream, codec());
    let frame = timeout(Duration::from_secs(3), wire.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("empty request"))??;
    let request = parse_json::<WorkerRequest>(&frame)?;
    let reply = match request {
        WorkerRequest::List => list(&args).await.map(|ids| WorkerReply::Sessions { ids }),
        WorkerRequest::Create { id } => create(&args, id).await.map(|_| WorkerReply::Ok),
        WorkerRequest::Terminate { id } => terminate(&args, id).await.map(|_| WorkerReply::Ok),
        WorkerRequest::Attach { id, size } => return attach(&args, wire, id, size).await,
    };
    timeout(
        Duration::from_secs(3),
        wire.send(json_frame(&reply.unwrap_or(WorkerReply::Error))?),
    )
    .await??;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    let args = Arc::new(Args::parse());
    let uid = unsafe { libc::geteuid() };
    ensure!(
        uid != 0 && args.server_uid != 0 && (uid != args.server_uid || args.local_development),
        "separate non-root accounts required"
    );
    ensure!(
        args.workspace.is_dir() && args.shell.is_absolute() && args.shell.is_file(),
        "invalid workspace or shell"
    );
    // Operator provides a private runtime directory. Remove only a stale socket.
    if args.socket.exists() {
        ensure!(
            UnixStream::connect(&args.socket).await.is_err(),
            "worker already running"
        );
        ensure!(
            std::os::unix::fs::FileTypeExt::is_socket(
                &fs::symlink_metadata(&args.socket)?.file_type()
            ),
            "unexpected socket path"
        );
        fs::remove_file(&args.socket)?;
    }
    unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(&args.socket)?;
    fs::set_permissions(&args.socket, fs::Permissions::from_mode(0o660))?;
    let slots = Arc::new(Semaphore::new(48));
    loop {
        let (stream, _) = listener.accept().await?;
        if let Ok(permit) = slots.clone().try_acquire_owned() {
            let args = args.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if handle(args, stream).await.is_err() {
                    tracing::debug!("worker request closed");
                }
            });
        }
    }
}
