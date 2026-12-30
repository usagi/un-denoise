//! Headless owner of the microphone route. It runs in its own process, so a
//! failing or closed window never interrupts audio. Clients send requests and
//! draw the returned status. They never infer state on their own.
#![cfg(all(windows, target_arch = "x86_64"))]

mod avatar;
mod caption;
mod clean;
pub mod midi;
mod pipe;
mod protocol;
mod replay;
mod service;
mod settings;
mod speech;
mod tune;

pub use avatar::Teller;
pub use caption::Scribe;
pub use pipe::{Client, Server, default_pipe};
pub use protocol::*;
pub use service::{Backend, Service, Studio, both_ends};
pub use settings::{Settings, default_path};
pub use speech::Speaker;
pub use undenoise_host::default_roles;

/// An update that broke off leaves files of two versions side by side. Refuse to start on them.
/// Call before settings are read or a device is opened.
pub fn whole_install() -> std::io::Result<()> {
    let program = std::env::current_exe()?;
    unmarked(program.parent().unwrap_or(&program))
}
fn unmarked(folder: &std::path::Path) -> std::io::Result<()> {
    match folder.join(".unpm-transaction").symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "an update was interrupted; open UNPackageManager to recover",
        )),
    }
}

/// CPU time used by the calling process, over all threads.
pub fn process_cpu() -> std::time::Duration {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    let read = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut ended,
            &mut kernel,
            &mut user,
        )
    };
    if read.is_err() {
        return Default::default();
    }
    let ticks = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    std::time::Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// A job holding a process and everything it starts from then on, so that
/// inference done in a child process is not left out of the shown load.
pub struct Family(windows::Win32::Foundation::HANDLE);
// The handle is only used for thread-safe queries.
unsafe impl Send for Family {}
unsafe impl Sync for Family {}
impl Family {
    /// Puts the calling process into a new job without limits.
    pub fn enter() -> std::io::Result<Self> {
        use windows::Win32::System::{
            JobObjects::{AssignProcessToJobObject, CreateJobObjectW},
            Threading::GetCurrentProcess,
        };
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            AssignProcessToJobObject(job.0, GetCurrentProcess())?;
            Ok(job)
        }
    }
    /// CPU time of all members, including those that have ended.
    pub fn cpu(&self) -> std::io::Result<std::time::Duration> {
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut v = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.0),
                JobObjectBasicAccountingInformation,
                (&raw mut v).cast(),
                size_of_val(&v) as u32,
                None,
            )?;
        }
        let ticks = v.TotalUserTime + v.TotalKernelTime;
        Ok(std::time::Duration::from_nanos(ticks as u64 * 100))
    }
}
impl Drop for Family {
    fn drop(&mut self) {
        // Closing a job without limits leaves its members running.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_broken_off_update_prevents_the_start() {
        let folder =
            std::env::temp_dir().join(format!("undenoise-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(super::unmarked(&folder).is_ok());
        std::fs::write(folder.join(".unpm-transaction"), "").unwrap();
        assert!(super::unmarked(&folder).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(super::whole_install().is_ok());
    }
    #[test]
    fn family_counts_ended_children() {
        let family = super::Family::enter().unwrap();
        let (all, own) = (family.cpu().unwrap(), super::process_cpu());
        let done = std::process::Command::new("cmd")
            .args(["/d", "/c", "for /l %i in (1,1,300000) do @rem"])
            .status()
            .unwrap();
        assert!(done.success());
        let children = (family.cpu().unwrap() - all).saturating_sub(super::process_cpu() - own);
        assert!(children.as_millis() >= 30, "{children:?}");
    }
}
