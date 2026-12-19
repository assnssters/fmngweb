//! Owns and terminates descendants of a terminal or bounded command.
use std::{ffi::c_void, io, ptr};
type Handle = *mut c_void;
#[repr(C)]
struct BasicLimits {
    per_process_time: i64,
    per_job_time: i64,
    flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}
#[repr(C)]
struct IoCounters {
    read_operations: u64,
    write_operations: u64,
    other_operations: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}
#[repr(C)]
struct ExtendedLimits {
    basic: BasicLimits,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(
        job: Handle,
        class: u32,
        information: *const c_void,
        length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}
pub struct Job(Handle);
// The owned kernel handle is valid across threads; no borrowed buffers escape.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
impl Job {
    pub fn assign(process: Handle) -> io::Result<Self> {
        Self::assign_with_flags(process, 0x0000_2000)
    }

    /// Use only for the LocalSystem manager job: its explicitly tracked
    /// cross-session agents need to break away, while shell/module jobs must not.
    pub fn assign_allow_breakaway(process: Handle) -> io::Result<Self> {
        Self::assign_with_flags(process, 0x0000_2000 | 0x0000_0800)
    }

    /// Test-only job membership for the Windows cross-session smoke. It omits
    /// KILL_ON_JOB_CLOSE so closing the test handle cannot terminate the caller.
    pub fn assign_smoke_breakaway(process: Handle) -> io::Result<Self> {
        Self::assign_with_flags(process, 0x0000_0800)
    }

    fn assign_with_flags(process: Handle, flags: u32) -> io::Result<Self> {
        let handle = unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(handle);
        let mut limits: ExtendedLimits = unsafe { std::mem::zeroed() };
        limits.basic.flags = flags;
        if unsafe {
            SetInformationJobObject(
                handle,
                9,
                (&limits as *const ExtendedLimits).cast(),
                size_of::<ExtendedLimits>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if unsafe { AssignProcessToJobObject(handle, process) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
    pub fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
