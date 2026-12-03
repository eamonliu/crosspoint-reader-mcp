use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    os::unix::{fs::MetadataExt, net::UnixDatagram},
    path::Path,
    time::Duration,
};

pub struct Instance {
    _lock: File,
    pub socket: UnixDatagram,
}

impl Instance {
    pub fn start(check_reader: bool) -> io::Result<Option<Self>> {
        let uid = unsafe { libc::geteuid() };
        let name = format!("crosspoint-tray-{uid}");
        // macOS limits sun_path to 104 bytes. The UID keeps this path per user.
        let directory = Path::new("/tmp").join(name);
        crosspoint_desktop_status::private_dir(&directory)?;
        let metadata = std::fs::metadata(&directory)?;
        if metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("lock"))?;
        let path = directory.join("launch.sock");
        match lock.try_lock() {
            Ok(()) => {
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                let socket = UnixDatagram::bind(path)?;
                socket.set_nonblocking(true)?;
                Ok(Some(Self {
                    _lock: lock,
                    socket,
                }))
            }
            Err(TryLockError::WouldBlock) => {
                let socket = UnixDatagram::unbound()?;
                let message = if check_reader { b"scan" } else { b"open" };
                for _ in 0..10 {
                    if socket.send_to(message, &path).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None)
            }
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}
