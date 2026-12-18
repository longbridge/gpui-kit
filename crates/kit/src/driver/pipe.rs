//! The Windows transport: a named pipe only the current user can open.
//!
//! `socket:<path>` listens on `\\.\pipe\<path with every `\`
//! replaced by `/`>`, so `C:\tmp\app.sock` becomes
//! `\\.\pipe\C:/tmp/app.sock`. The path names no file on Windows:
//! nothing is created at it and nothing is removed from it.

use std::{
    ffi::OsStr,
    fs::File,
    io::{BufReader, Write},
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, RawHandle},
    },
    path::Path,
    thread::sleep,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, FALSE,
            GetLastError, HANDLE, HLOCAL, LocalFree,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
                PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{PCWSTR, PWSTR},
};

/// One connection at a time, as on Unix: a second client is refused until the
/// first connection ends.
const INSTANCES: u32 = 1;
const BUFFER: u32 = 64 * 1024;
/// How long to wait before asking again after an accept that failed for a
/// reason other than a client that left, so a bad handle cannot spin a core.
const BACKOFF: Duration = Duration::from_millis(100);

/// A pipe instance that serves one connection at a time.
pub(crate) struct Pipe {
    file: File,
}

impl Pipe {
    /// Creates the pipe and refuses a name another process already serves.
    pub(crate) fn listen(path: &Path) -> Result<Self, String> {
        let name = pipe_name(path);
        let wide_name = wide(&name);
        let user = current_user()?;
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                INSTANCES,
                BUFFER,
                BUFFER,
                0,
                Some(&user.attributes),
            )
        };
        drop(user);
        if handle.is_invalid() {
            let error = unsafe { GetLastError() };
            return Err(if is_served(&name) {
                format!("{} is in use by another process", path.display())
            } else {
                format!(
                    "cannot listen on {}: Windows error {}",
                    path.display(),
                    error.0
                )
            });
        }
        Ok(Self {
            file: unsafe { File::from_raw_handle(handle.0 as RawHandle) },
        })
    }

    /// The pipe's handle, for the calls that take one.
    fn handle(&self) -> HANDLE {
        HANDLE(self.file.as_raw_handle())
    }

    /// Waits for a client. Returns `false` when none was accepted: a client
    /// that is gone before it was accepted resets the instance and is waited
    /// for again, and any other failure backs off first.
    pub(crate) fn accept(&self) -> bool {
        match unsafe { ConnectNamedPipe(self.handle(), None) } {
            Ok(()) => true,
            Err(_) => {
                let error = unsafe { GetLastError() };
                if error == ERROR_PIPE_CONNECTED {
                    return true;
                }
                unsafe {
                    let _ = DisconnectNamedPipe(self.handle());
                };
                if error != ERROR_NO_DATA {
                    sleep(BACKOFF);
                }
                false
            }
        }
    }

    /// A reader for the connected client, on its own handle.
    pub(crate) fn reader(&self) -> std::io::Result<BufReader<File>> {
        Ok(BufReader::new(self.file.try_clone()?))
    }

    /// Writes one reply line to the connected client.
    pub(crate) fn reply(&mut self, line: &str) -> std::io::Result<()> {
        writeln!(self.file, "{line}")?;
        self.file.flush()
    }

    /// Releases the client so the instance can serve the next one.
    pub(crate) fn disconnect(&self) {
        unsafe {
            let _ = DisconnectNamedPipe(self.handle());
        };
    }
}

/// The pipe name `socket:<path>` listens on.
pub(crate) fn pipe_name(path: &Path) -> String {
    format!(r"\\.\pipe\{}", path.to_string_lossy().replace('\\', "/"))
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

/// Whether a pipe of that name is served. The probe consumes no instance.
fn is_served(name: &str) -> bool {
    let wide_name = wide(name);
    unsafe {
        WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), 0).as_bool()
            || GetLastError() != ERROR_FILE_NOT_FOUND
    }
}

/// A security descriptor that grants the current user and nobody else, the
/// equivalent of the `0700` directory and `0600` socket the Unix transport
/// binds.
struct CurrentUser {
    attributes: SECURITY_ATTRIBUTES,
    descriptor: PSECURITY_DESCRIPTOR,
}

impl Drop for CurrentUser {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
    }
}

fn current_user() -> Result<CurrentUser, String> {
    let sid = current_user_sid()?;
    unsafe {
        let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(|error| format!("cannot restrict the pipe to the current user: {error}"))?;
        Ok(CurrentUser {
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: FALSE,
            },
            descriptor,
        })
    }
}

/// The current user's SID in string form.
fn current_user_sid() -> Result<String, String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|error| format!("cannot read the current user: {error}"))?;
        let mut length = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut length);
        // `TOKEN_USER` holds a pointer, so the buffer has to be pointer-aligned.
        let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
        let user = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            length,
            &mut length,
        )
        .map_err(|error| format!("cannot read the current user: {error}"));
        let _ = CloseHandle(token);
        user?;
        let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut text)
            .map_err(|error| format!("cannot read the current user: {error}"))?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0 as _)));
        sid.map_err(|error| format!("cannot read the current user: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows::Win32::Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSidToSidW,
            GetNamedSecurityInfoW, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, PSID,
    };

    #[test]
    fn names_the_pipe_after_the_path() {
        assert_eq!(
            pipe_name(Path::new(r"C:\tmp\app.sock")),
            r"\\.\pipe\C:/tmp/app.sock"
        );
        assert_eq!(
            pipe_name(Path::new("/tmp/app.sock")),
            r"\\.\pipe\/tmp/app.sock"
        );
        assert_eq!(pipe_name(Path::new("app.sock")), r"\\.\pipe\app.sock");
    }

    #[test]
    fn refuses_a_name_in_use_and_serves_a_free_one() {
        let path = PathBuf::from(format!(
            r"C:\gpui-kit-driver-test-{}.sock",
            std::process::id()
        ));
        let name = pipe_name(&path);

        let first = Pipe::listen(&path).expect("a free name is served");
        let Err(error) = Pipe::listen(&path) else {
            panic!("a name in use is refused");
        };
        assert!(error.contains("in use"), "{error}");

        drop(first);
        let second = Pipe::listen(&path).expect("the name is free again");
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .expect("a client can connect");
        drop(second);
    }

    #[test]
    fn grants_only_the_current_user() {
        let path = PathBuf::from(format!(
            r"C:\gpui-kit-driver-acl-{}.sock",
            std::process::id()
        ));
        let name = pipe_name(&path);
        let pipe = Pipe::listen(&path).expect("a free name is served");
        let dacl = dacl(&name);
        drop(pipe);

        let sid = current_user_sid().expect("the current user has a SID");
        assert!(dacl.starts_with("D:P("), "{dacl}");
        assert_eq!(dacl.matches("(A;").count(), 1, "{dacl}");
        // Windows writes well-known accounts back as an alias, such as `LA`
        // for the built-in administrator, so compare the SIDs, not the text.
        let trustee = dacl
            .trim_end_matches(')')
            .rsplit(';')
            .next()
            .unwrap_or_default();
        assert!(same_sid(trustee, &sid), "{dacl} does not grant {sid}");
    }

    /// Whether two SID strings (full or SDDL aliases) name the same account.
    fn same_sid(a: &str, b: &str) -> bool {
        let parse = |text: &str| {
            let wide_text = wide(text);
            let mut sid = PSID::default();
            unsafe { ConvertStringSidToSidW(PCWSTR(wide_text.as_ptr()), &mut sid) }
                .unwrap_or_else(|error| panic!("{text} is not a SID: {error}"));
            sid
        };
        let (a, b) = (parse(a), parse(b));
        unsafe {
            let same = EqualSid(a, b).is_ok();
            LocalFree(Some(HLOCAL(a.0)));
            LocalFree(Some(HLOCAL(b.0)));
            same
        }
    }

    /// The pipe's DACL in SDDL, as Windows reads it back.
    fn dacl(name: &str) -> String {
        let wide_name = wide(name);
        unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let status = GetNamedSecurityInfoW(
                PCWSTR(wide_name.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut descriptor,
            );
            assert_eq!(status.0, 0, "the pipe security is readable");
            let mut text = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .expect("the DACL converts to SDDL");
            let sddl = text.to_string().expect("the SDDL is UTF-16");
            LocalFree(Some(HLOCAL(text.0 as _)));
            LocalFree(Some(HLOCAL(descriptor.0)));
            sddl
        }
    }
}
