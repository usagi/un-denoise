//! Local control channel. Only the current Windows user and the system
//! account may open it, and never from another computer.
use crate::{
    protocol::{Message, PROTOCOL, Reply, Request},
    service::{Backend, Service},
};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree,
            WAIT_OBJECT_0,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_SYNCHRONIZE,
                WaitForSingleObject,
            },
        },
    },
    core::{HSTRING, PWSTR},
};

const CLIENTS: u32 = 8;
/// Longer than any request, short enough to bound a broken client.
const LINE: u64 = 64 * 1024;

fn user_sid() -> io::Result<String> {
    // Aligned storage for TOKEN_USER followed by its variable-length SID.
    let mut buffer = [0u64; 32];
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut used = 0;
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut used,
        );
        let _ = CloseHandle(token);
        read?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string().map_err(io::Error::other);
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// One service per Windows user.
pub fn default_pipe() -> io::Result<String> {
    Ok(format!(r"\\.\pipe\USAGI.NETWORK.UNDeNoise.{}", user_sid()?))
}

struct Descriptor(PSECURITY_DESCRIPTOR);
// A uniquely owned, immutable heap block without thread affinity.
unsafe impl Send for Descriptor {}
impl Descriptor {
    fn owner_only() -> io::Result<Self> {
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{})(A;;GA;;;SY)", user_sid()?));
        let mut d = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut d,
                None,
            )?;
        }
        Ok(Self(d))
    }
}
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

pub struct Server {
    name: HSTRING,
    access: Descriptor,
    next: File,
}
impl Server {
    /// Fails if another process already serves this name.
    pub fn bind(name: &str) -> io::Result<Self> {
        let name = HSTRING::from(name);
        let access = Descriptor::owner_only()?;
        let next = Self::instance(&name, &access, true)?;
        Ok(Self { name, access, next })
    }
    fn instance(name: &HSTRING, access: &Descriptor, first: bool) -> io::Result<File> {
        let mut mode = PIPE_ACCESS_DUPLEX;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: access.0.0,
            bInheritHandle: false.into(),
        };
        unsafe {
            let handle = CreateNamedPipeW(
                name,
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                CLIENTS,
                LINE as u32,
                LINE as u32,
                0,
                Some(&security),
            );
            if handle.is_invalid() {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(handle.0).into())
        }
    }
    /// Serves until the process ends or no further client can be accepted.
    pub fn serve<B: Backend>(mut self, service: &Arc<Service<B>>) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        loop {
            let connected = unsafe { ConnectNamedPipe(HANDLE(self.next.as_raw_handle()), None) };
            if let Err(e) = connected
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                return Err(e.into());
            }
            // Eight clients at once is far beyond a window and a command line.
            let next = loop {
                match Self::instance(&self.name, &self.access, false) {
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    other => break other?,
                }
            };
            let client = std::mem::replace(&mut self.next, next);
            let service = service.clone();
            thread::Builder::new()
                .name("Client".into())
                .spawn(move || {
                    // A client that disappears ends only its own connection.
                    let _ = answer(client, &service);
                })?;
        }
    }
}

fn read_line(reader: &mut BufReader<File>) -> io::Result<Option<String>> {
    let mut line = String::new();
    if reader.by_ref().take(LINE).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized message",
        ));
    }
    Ok(Some(line))
}

fn answer<B: Backend>(pipe: File, service: &Service<B>) -> io::Result<()> {
    let mut writer = pipe.try_clone()?;
    let mut reader = BufReader::new(pipe);
    while let Some(line) = read_line(&mut reader)? {
        let request = match serde_json::from_str::<Message>(&line) {
            Ok(m) if m.v == PROTOCOL => Ok(m.request),
            Ok(m) => Err(format!("protocol {} is not supported, use {PROTOCOL}", m.v)),
            Err(e) => Err(format!("invalid request: {e}")),
        };
        let quit = matches!(request, Ok(Request::Quit));
        let reply = match request {
            // End only after the client has read the reply.
            Ok(Request::Quit) => service.handle(Request::Status),
            Ok(request) => service.handle(request),
            Err(error) => Reply {
                error: Some(error),
                ..service.handle(Request::Status)
            },
        };
        let mut text = serde_json::to_vec(&reply)?;
        text.push(b'\n');
        let sent = writer.write_all(&text).and_then(|()| writer.sync_all());
        if quit {
            service.quit();
        }
        sent?;
    }
    Ok(())
}

pub struct Client {
    reader: BufReader<File>,
    writer: File,
}
impl Client {
    /// NotFound means that no service is running.
    pub fn connect(name: &str) -> io::Result<Self> {
        const IDENTIFICATION: u32 = 1 << 16;
        let end = Instant::now() + Duration::from_secs(2);
        let pipe = loop {
            // The service may learn who is calling but not act as the caller.
            let opened = OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(IDENTIFICATION)
                .open(name);
            match opened {
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                        && Instant::now() < end =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                other => break other?,
            }
        };
        Ok(Self {
            writer: pipe.try_clone()?,
            reader: BufReader::new(pipe),
        })
    }
    /// Blocks until the service answers. Keep it off a drawing thread.
    pub fn call(&mut self, request: Request) -> io::Result<Reply> {
        let mut text = serde_json::to_vec(&Message {
            v: PROTOCOL,
            request,
        })?;
        text.push(b'\n');
        self.writer.write_all(&text)?;
        let line = read_line(&mut self.reader)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        Ok(serde_json::from_str(&line)?)
    }
    fn server(&self) -> io::Result<OwnedHandle> {
        let mut id = 0;
        unsafe {
            GetNamedPipeServerProcessId(HANDLE(self.writer.as_raw_handle()), &mut id)?;
            let process = OpenProcess(PROCESS_SYNCHRONIZE, false, id)?;
            Ok(OwnedHandle::from_raw_handle(process.0))
        }
    }
    /// Ends the service and waits until its program file is free to be replaced.
    pub fn quit(mut self) -> io::Result<()> {
        let process = self.server();
        // The sound must end even if the wait is not possible.
        self.call(Request::Quit)?;
        drop(self);
        match unsafe { WaitForSingleObject(HANDLE(process?.as_raw_handle()), 5000) } {
            WAIT_OBJECT_0 => Ok(()),
            _ => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}
