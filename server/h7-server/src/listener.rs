//! The local pipe: a named pipe on Windows, a Unix socket elsewhere. Only
//! one server listens per endpoint.

use std::io;
use std::path::Path;

#[cfg(windows)]
pub use windows::Listener;
/// Owner-only access on Windows, for the pipe and for private files.
#[cfg(windows)]
pub use windows::security;

#[cfg(unix)]
pub use unix::Listener;

#[cfg(windows)]
mod windows {
    use super::*;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    use self::security::Descriptor;

    pub struct Listener {
        name: String,
        /// The instance the next client connects to; none when making it
        /// failed (the next accept tries again).
        next: Option<NamedPipeServer>,
        /// Who may open the pipe: this user and SYSTEM, nobody else.
        descriptor: Descriptor,
    }

    impl Listener {
        /// Creates the pipe. `None` if its name is taken: by another server, or
        /// by another program (another user can create any free name).
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            let name = endpoint.to_string_lossy().into_owned();
            let descriptor = Descriptor::owner_only()?;
            let mut options = ServerOptions::new();
            options.first_pipe_instance(true);
            match create(&options, &name, &descriptor) {
                Ok(next) => Ok(Some(Listener {
                    name,
                    next: Some(next),
                    descriptor,
                })),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
                Err(e) => Err(e),
            }
        }

        /// Waits for a client, then readies the pipe for the next one.
        /// A client that connected is served even if the next instance
        /// cannot be made yet: that is tried again at the next accept,
        /// rather than the connected instance (whose `connect` returns at
        /// once) being waited on again and again.
        pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
            if self.next.is_none() {
                self.next = Some(self.fresh()?);
            }
            if let Some(next) = self.next.as_mut() {
                next.connect().await?;
            }
            let connected = self.next.take();
            self.next = self.fresh().ok();
            connected.ok_or_else(|| io::Error::other("no pipe instance"))
        }

        fn fresh(&self) -> io::Result<NamedPipeServer> {
            create(&ServerOptions::new(), &self.name, &self.descriptor)
        }
    }

    /// Every instance gets the same descriptor: without one, Windows lets
    /// Everyone and Anonymous open the pipe for reading.
    fn create(
        options: &ServerOptions,
        name: &str,
        descriptor: &Descriptor,
    ) -> io::Result<NamedPipeServer> {
        let mut attributes = descriptor.attributes();
        // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES whose
        // descriptor lives in `descriptor`, which outlives this call.
        unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) }
    }

    pub mod security {
        use std::fs::File;
        use std::io;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use std::path::Path;
        use std::ptr;

        use windows_sys::Win32::Foundation::{
            CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        };
        use windows_sys::Win32::Security::Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        };
        use windows_sys::Win32::Security::{
            ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
            TOKEN_QUERY, TOKEN_USER, TokenUser,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        /// A security descriptor made by Windows, freed with it.
        pub struct Descriptor(PSECURITY_DESCRIPTOR);

        // SAFETY: the descriptor is self-relative, owned by this value
        // alone and never written after it is made.
        unsafe impl Send for Descriptor {}
        // SAFETY: as above; it is only read.
        unsafe impl Sync for Descriptor {}

        impl Descriptor {
            /// Full access for the user this process runs as and for
            /// SYSTEM; no one else, and nothing inherited.
            pub fn owner_only() -> io::Result<Descriptor> {
                Descriptor::from_sddl(&owner_only_sddl(&current_user_sid()?))
            }

            fn from_sddl(sddl: &str) -> io::Result<Descriptor> {
                let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
                let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
                // SAFETY: `wide` is NUL-terminated; on success Windows
                // hands over `descriptor`, freed in `drop`.
                let made = unsafe {
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        wide.as_ptr(),
                        SDDL_REVISION_1,
                        &mut descriptor,
                        ptr::null_mut(),
                    )
                };
                if made == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Descriptor(descriptor))
            }

            pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
                SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: self.0,
                    bInheritHandle: 0,
                }
            }
        }

        impl Drop for Descriptor {
            fn drop(&mut self) {
                // SAFETY: made by Windows with LocalAlloc, freed once.
                unsafe { LocalFree(self.0) };
            }
        }

        /// A protected DACL with two entries: `sid` and SYSTEM.
        pub fn owner_only_sddl(sid: &str) -> String {
            format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)")
        }

        /// As [`owner_only_sddl`], and files and folders made inside
        /// inherit it.
        pub fn owner_only_folder_sddl(sid: &str) -> String {
            format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)")
        }

        /// `path` for the wide Windows calls, NUL-terminated. Unlike
        /// `std::fs`, they take a path over `MAX_PATH` only in the
        /// verbatim `\\?\` form, so every path gets it.
        fn wide(path: &Path) -> io::Result<Vec<u16>> {
            let full: Vec<u16> = std::path::absolute(path)?
                .as_os_str()
                .encode_wide()
                .collect();
            let starts = |prefix: &str| full.iter().copied().take(4).eq(prefix.encode_utf16());
            let (prefix, rest): (&str, &[u16]) = if starts(r"\\?\") || starts(r"\\.\") {
                ("", &full)
            } else if full.starts_with(&[u16::from(b'\\'), u16::from(b'\\')]) {
                // `\\server\share` becomes `\\?\UNC\server\share`.
                (r"\\?\UNC", &full[1..])
            } else {
                (r"\\?\", &full)
            };
            let mut name: Vec<u16> = prefix.encode_utf16().collect();
            name.extend_from_slice(rest);
            name.push(0);
            Ok(name)
        }

        /// Gives the folder at `path` a protected DACL for this user and
        /// SYSTEM only, inherited by what is made in it: what chmod 0700
        /// does on Unix.
        pub fn own_folder(path: &Path) -> io::Result<()> {
            let descriptor = Descriptor::from_sddl(&owner_only_folder_sddl(&current_user_sid()?))?;
            let name = wide(path)?;
            // SAFETY: `descriptor` is valid and outlives both calls, which
            // only read it; `name` is NUL-terminated.
            unsafe {
                let (mut present, mut defaulted) = (0, 0);
                let mut dacl: *mut ACL = ptr::null_mut();
                if GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted)
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
                let set = SetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    dacl,
                    ptr::null(),
                );
                if set != 0 {
                    return Err(io::Error::from_raw_os_error(set as i32));
                }
            }
            Ok(())
        }

        /// Creates the file at `path`, which must not exist, for writing,
        /// with a DACL for this user and SYSTEM only from the start: what
        /// mode 0600 does on Unix. Nothing is inherited from the folder.
        pub fn create_private_file(path: &Path) -> io::Result<File> {
            let descriptor = Descriptor::from_sddl(&format!(
                "D:P(A;;FA;;;{})(A;;FA;;;SY)",
                current_user_sid()?
            ))?;
            let attributes = descriptor.attributes();
            let name = wide(path)?;
            // SAFETY: `name` is NUL-terminated; `attributes` points at
            // `descriptor`, which outlives the call. A good handle is
            // owned by the returned `File`.
            unsafe {
                let handle = CreateFileW(
                    name.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    &attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error());
                }
                Ok(File::from_raw_handle(handle))
            }
        }

        /// The SID of the user this process runs as, as `S-1-5-...`.
        pub fn current_user_sid() -> io::Result<String> {
            // SAFETY: plain Win32 calls; the token is closed, the buffer
            // is 8-byte aligned and as long as Windows asked for, and the
            // SID string is freed once copied.
            unsafe {
                let mut token: HANDLE = ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut len = 0u32;
                GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut len);
                let mut buffer = vec![0u64; (len as usize).div_ceil(8).max(1)];
                let got = GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    len,
                    &mut len,
                );
                let error = io::Error::last_os_error();
                CloseHandle(token);
                if got == 0 {
                    return Err(error);
                }
                let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
                let mut text: *mut u16 = ptr::null_mut();
                if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut n = 0;
                while *text.add(n) != 0 {
                    n += 1;
                }
                let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
                LocalFree(text.cast());
                Ok(sid)
            }
        }
    }

    impl Listener {
        /// Stops taking clients.
        pub fn close(self) -> Bound {
            Bound
        }
    }

    /// A pipe goes with its last handle: nothing to clean up.
    pub struct Bound;

    impl Bound {
        pub fn cleanup(self) {}
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]

        use std::time::Duration;

        use tokio::net::windows::named_pipe::ClientOptions;

        use super::*;

        #[tokio::test]
        async fn a_client_that_leaves_before_it_is_accepted_does_not_stop_the_next() {
            let name = format!(r"\\.\pipe\h7-test-accept-{}", std::process::id());
            let mut listener = Listener::bind(Path::new(&name)).unwrap().unwrap();
            // Connects and leaves before the server waits for it.
            drop(ClientOptions::new().open(&name).unwrap());
            let first = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
            assert!(first.is_ok(), "accept hung");
            // It is accepted (as a stream that ends at once), and the
            // pipe is ready for the next client: no broken instance is
            // waited on again.
            assert!(first.unwrap().is_ok());
            let next = tokio::spawn({
                let name = name.clone();
                async move {
                    loop {
                        match ClientOptions::new().open(&name) {
                            Ok(client) => return client,
                            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                        }
                    }
                }
            });
            let accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
            assert!(
                accepted.is_ok_and(|a| a.is_ok()),
                "no client was accepted after the one that left"
            );
            next.abort();
        }

        #[tokio::test]
        async fn only_this_user_and_system_may_open_the_pipe() {
            use std::os::windows::fs::OpenOptionsExt;
            use std::os::windows::io::AsRawHandle;

            use windows_sys::Win32::Foundation::LocalFree;
            use windows_sys::Win32::Security::Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW,
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_KERNEL_OBJECT,
            };
            use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

            const READ_CONTROL: u32 = 0x0002_0000;

            /// The DACL of `descriptor` as SDDL; frees `descriptor`.
            unsafe fn dacl_sddl(descriptor: PSECURITY_DESCRIPTOR) -> String {
                // SAFETY: `descriptor` is valid and LocalAlloc'd; the
                // string Windows returns is freed once copied.
                unsafe {
                    let mut text: *mut u16 = std::ptr::null_mut();
                    let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        descriptor,
                        SDDL_REVISION_1,
                        DACL_SECURITY_INFORMATION,
                        &mut text,
                        std::ptr::null_mut(),
                    );
                    assert_ne!(converted, 0, "{}", io::Error::last_os_error());
                    let mut n = 0;
                    while *text.add(n) != 0 {
                        n += 1;
                    }
                    let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
                    LocalFree(text.cast());
                    LocalFree(descriptor);
                    sddl
                }
            }

            let name = format!(r"\\.\pipe\h7-test-dacl-{}", std::process::id());
            let _listener = Listener::bind(Path::new(&name)).unwrap().unwrap();
            let client = std::fs::OpenOptions::new()
                .access_mode(READ_CONTROL)
                .open(&name)
                .unwrap();
            // SAFETY: the handle is open for READ_CONTROL.
            let actual = unsafe {
                let mut descriptor = std::ptr::null_mut();
                let got = GetSecurityInfo(
                    client.as_raw_handle(),
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut descriptor,
                );
                assert_eq!(got, 0, "GetSecurityInfo failed: {got}");
                dacl_sddl(descriptor)
            };
            // The same DACL as Windows writes it back (a SID may come out
            // as an alias such as LA, and GA as FA once on a file).
            let sid = security::current_user_sid().unwrap();
            let wanted: Vec<u16> = format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            // SAFETY: `wanted` is NUL-terminated.
            let expected = unsafe {
                let mut descriptor = std::ptr::null_mut();
                let made = ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wanted.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                );
                assert_ne!(made, 0, "{}", io::Error::last_os_error());
                dacl_sddl(descriptor)
            };
            // A pipe made with the default descriptor also lets Everyone
            // (WD) and Anonymous (AN) read it.
            assert_eq!(actual, expected);
            assert!(
                !actual.contains(";WD)") && !actual.contains(";AN)"),
                "{actual}"
            );
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use tokio::net::{UnixListener, UnixStream};

    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;

    pub struct Listener {
        listener: UnixListener,
        bound: Bound,
        /// The user this server runs as: the socket file's owner.
        owner: u32,
    }

    /// The socket file this server made, to remove when it stops, but
    /// only if it is still that one.
    pub struct Bound {
        path: PathBuf,
        /// Its device, inode and change time (an inode number is often
        /// reused at once for the next file).
        id: Option<(u64, u64, i64, i64)>,
    }

    fn id(path: &Path) -> Option<(u64, u64, i64, i64)> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
    }

    impl Listener {
        /// Binds the socket. `None` if a server answers on it; a stale
        /// socket file is replaced (the caller holds the home's lock, so
        /// no other server is binding it).
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            if endpoint.exists() {
                if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                    return Ok(None);
                }
                std::fs::remove_file(endpoint)?;
            }
            let listener = UnixListener::bind(endpoint)?;
            // Only this user may connect: the socket's mode, and each
            // client's user checked in `accept`.
            std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
            let owner = std::fs::metadata(endpoint)?.uid();
            let bound = Bound {
                path: endpoint.to_path_buf(),
                id: id(endpoint),
            };
            Ok(Some(Listener {
                listener,
                bound,
                owner,
            }))
        }

        /// The next client, if it runs as this server's user; one of
        /// another user is an error (logged, and the server goes on).
        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            let stream = self.listener.accept().await?.0;
            let uid = stream.peer_cred()?.uid();
            if uid != self.owner {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("a client of another user (uid {uid}), refused"),
                ));
            }
            Ok(stream)
        }

        /// Stops taking clients.
        pub fn close(self) -> Bound {
            self.bound
        }
    }

    impl Bound {
        /// Removes the socket file, if it is still the one this server
        /// made.
        pub fn cleanup(self) {
            if self.id.is_some() && id(&self.path) == self.id {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]

        use super::*;

        // The socket took its mode from the umask, so another user could
        // connect and drive Claude as this one.
        #[tokio::test]
        async fn only_this_user_may_connect() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("s.sock");
            let mut listener = Listener::bind(&path).unwrap().unwrap();
            let mode = std::fs::metadata(&path).unwrap().mode();
            assert_eq!(mode & 0o777, 0o600, "{mode:o}");
            let _client = UnixStream::connect(&path).await.unwrap();
            assert!(listener.accept().await.is_ok());
            listener.close().cleanup();
        }

        #[tokio::test]
        async fn a_socket_another_server_made_is_left_alone() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("s.sock");
            let ours = Listener::bind(&path).unwrap().unwrap().close();
            // Another server's, bound since.
            std::fs::remove_file(&path).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            let theirs = Listener::bind(&path).unwrap().unwrap();
            ours.cleanup();
            assert!(path.exists(), "the other server's socket was removed");
            theirs.close().cleanup();
            assert!(!path.exists());
        }
    }
}
