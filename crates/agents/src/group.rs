//! Detener al agente y a lo que él haya abierto, también si se cancela a mitad.

use tokio::process::Child;

#[cfg(unix)]
pub struct Group(Option<i32>);

#[cfg(unix)]
impl Group {
    /// El agente tiene que haberse abierto con `process_group(0)`.
    pub fn of(child: &Child) -> Self {
        Self(child.id().and_then(|p| i32::try_from(p).ok()))
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // SAFETY: solo envía una señal al grupo que creó este proceso.
            unsafe { libc::killpg(pid, libc::SIGTERM) };
        }
    }
}

/// Un "trabajo" de Windows: al cerrarse termina todo lo que contiene.
#[cfg(windows)]
pub struct Group {
    _job: Option<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Group {
    pub fn of(child: &Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: el identificador recién creado no es de nadie más, `limits` es del tipo que pide esa consulta y
        // el del proceso sigue abierto mientras exista `child`.
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            (!job.is_null()).then(|| OwnedHandle::from_raw_handle(job)).filter(|job| {
                let (job, size) = (job.as_raw_handle(), size_of_val(&limits) as u32);
                SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) != 0
                    && child.raw_handle().is_some_and(|process| AssignProcessToJobObject(job, process) != 0)
            })
        };
        Self { _job: job }
    }
}
