//! The local pipe: a named pipe on Windows, a Unix socket elsewhere. Only
//! one server listens per endpoint.

use std::io;
use std::path::Path;

#[cfg(windows)]
pub use windows::Listener;

#[cfg(unix)]
pub use unix::Listener;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ptr;

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub struct Listener {
        name: String,
        /// The pipe's security descriptor, in SDDL, NUL-terminated.
        sddl: Vec<u16>,
        next: NamedPipeServer,
    }

    impl Listener {
        /// Creates the pipe. `None` if another server has it.
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            let name = endpoint.to_string_lossy().into_owned();
            let sddl = owner_only()?;
            let mut first = ServerOptions::new();
            first.first_pipe_instance(true);
            match create(&first, &name, &sddl) {
                Ok(next) => Ok(Some(Listener { name, sddl, next })),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
                Err(e) => Err(e),
            }
        }

        /// Waits for a client, then readies the pipe for the next one.
        pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
            self.next.connect().await?;
            let fresh = create(&ServerOptions::new(), &self.name, &self.sddl)?;
            Ok(std::mem::replace(&mut self.next, fresh))
        }
    }

    /// A descriptor that lets only this user (and SYSTEM) open the pipe or
    /// add instances to it. The default one lets every local user, and
    /// anonymous ones, open it for reading.
    fn owner_only() -> io::Result<Vec<u16>> {
        let sid = current_user_sid()?;
        Ok(format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect())
    }

    fn create(options: &ServerOptions, name: &str, sddl: &[u16]) -> io::Result<NamedPipeServer> {
        // SAFETY: `sddl` is NUL-terminated; the descriptor Windows allocates
        // is freed below, after the pipe is created (which copies it).
        unsafe {
            let mut descriptor = ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let pipe =
                options.create_with_security_attributes_raw(name, (&raw mut attributes).cast());
            LocalFree(descriptor);
            pipe
        }
    }

    /// The SID of the user this process runs as, as text (`S-1-5-21-...`).
    fn current_user_sid() -> io::Result<String> {
        // SAFETY: plain Win32 calls; the token handle is closed and the SID
        // text freed before returning. The buffer is u64-aligned, enough
        // for TOKEN_USER.
        unsafe {
            let mut token = ptr::null_mut();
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
                (buffer.len() * 8) as u32,
                &mut len,
            );
            let error = io::Error::last_os_error();
            CloseHandle(token);
            if got == 0 {
                return Err(error);
            }
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = ptr::null_mut();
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
        async fn only_this_user_and_system_may_open_the_pipe() {
            use std::os::windows::io::AsRawHandle;

            use windows_sys::Win32::Security::Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
                SE_KERNEL_OBJECT,
            };
            use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

            /// A descriptor's DACL as SDDL; frees the descriptor.
            unsafe fn dacl_text(descriptor: PSECURITY_DESCRIPTOR) -> String {
                unsafe {
                    let mut text = std::ptr::null_mut();
                    assert_ne!(
                        ConvertSecurityDescriptorToStringSecurityDescriptorW(
                            descriptor,
                            SDDL_REVISION_1,
                            DACL_SECURITY_INFORMATION,
                            &mut text,
                            std::ptr::null_mut(),
                        ),
                        0
                    );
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
            let mut listener = Listener::bind(Path::new(&name)).unwrap().unwrap();
            let sddl = unsafe {
                let mut descriptor = std::ptr::null_mut();
                let status = GetSecurityInfo(
                    listener.next.as_raw_handle(),
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut descriptor,
                );
                assert_eq!(status, 0, "cannot read the pipe's security");
                dacl_text(descriptor)
            };
            // Windows writes some SIDs back as aliases (the built-in
            // Administrator as LA): compare with ours, read back the same way.
            let wanted = unsafe {
                let mut descriptor = std::ptr::null_mut();
                assert_ne!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        owner_only().unwrap().as_ptr(),
                        SDDL_REVISION_1,
                        &mut descriptor,
                        std::ptr::null_mut(),
                    ),
                    0
                );
                dacl_text(descriptor)
            };
            // This user's entry and SYSTEM's; none for Everyone (WD),
            // anonymous users (AN) or anyone else.
            assert_eq!(sddl, wanted);
            assert_eq!(sddl.matches("(A;").count(), 2, "{sddl}");
            assert!(sddl.contains(";;;SY)"), "{sddl}");
            assert!(
                !sddl.contains(";;;WD)") && !sddl.contains(";;;AN)"),
                "{sddl}"
            );
            // A second instance (the next client's) still gets made.
            let client = tokio::spawn({
                let name = name.clone();
                async move { ClientOptions::new().open(&name) }
            });
            let accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
            assert!(
                accepted.is_ok_and(|a| a.is_ok()),
                "the pipe was not readied again"
            );
            assert!(client.await.unwrap().is_ok());
        }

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
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use tokio::net::{UnixListener, UnixStream};

    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    pub struct Listener {
        listener: UnixListener,
        bound: Bound,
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
            let bound = Bound {
                path: endpoint.to_path_buf(),
                id: id(endpoint),
            };
            Ok(Some(Listener { listener, bound }))
        }

        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            Ok(self.listener.accept().await?.0)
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
