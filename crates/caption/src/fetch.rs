//! Downloads through Windows, which knows the proxy and the certificates of this PC.
use std::{ffi::c_void, io, io::Write, ptr::null};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{HSTRING, PCWSTR},
};

struct Handle(*mut c_void);
impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw))
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn number(request: &Handle, what: u32) -> io::Result<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            what | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR(null()),
            Some((&raw mut value).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
    }
    Ok(value)
}

/// HTTPS only, also after a redirection. `tell` hears the bytes so far.
pub fn get(
    host: &str,
    path: &str,
    to: &mut impl Write,
    mut tell: impl FnMut(u64),
) -> io::Result<()> {
    unsafe {
        let agent = HSTRING::from("captions/1");
        let session = Handle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR(null()),
            PCWSTR(null()),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            &HSTRING::from("GET"),
            &HSTRING::from(path),
            PCWSTR(null()),
            PCWSTR(null()),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let status = number(&request, WINHTTP_QUERY_STATUS_CODE)?;
        if status != 200 {
            return Err(io::Error::other(format!("{host} answered {status}")));
        }
        let whole = number(&request, WINHTTP_QUERY_CONTENT_LENGTH).ok();
        let (mut block, mut got) = (vec![0u8; 1 << 16], 0u64);
        loop {
            let mut n = 0u32;
            WinHttpReadData(
                request.0,
                block.as_mut_ptr().cast(),
                block.len() as u32,
                &mut n,
            )?;
            if n == 0 {
                break;
            }
            to.write_all(&block[..n as usize])?;
            got += u64::from(n);
            tell(got);
        }
        if whole.is_some_and(|w| u64::from(w) != got) {
            return Err(io::Error::other(format!(
                "{host} broke off after {got} bytes"
            )));
        }
        Ok(())
    }
}
