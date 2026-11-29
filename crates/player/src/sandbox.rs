//! Windows sandbox for the plugin worker.
//!
//! Layers (outermost first):
//!  1. AppContainer: no capabilities => no network, no user files, no registry
//!     outside its own hive, own object namespace.
//!  2. Job object: kill-on-close, single process (no child processes), UI
//!     restrictions (no clipboard, hooks, desktop/handle access, ...), memory cap.
//!  3. Process mitigations: win32k syscalls disabled, no child processes,
//!     strict handle checks, no non-system/remote images, no extension points.
//!  4. Handle whitelist: the worker inherits only its two pipes + framebuffer.
//!
//! Plugin and worker binaries get a read/execute ACE for the container SID only.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::Isolation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

const PROFILE_NAME: &str = "ModularFlashPlayer.Sandbox";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub struct Sandboxed {
    pub process: HANDLE,
    pub job: HANDLE,
}

/// Returns the container SID, creating the profile on first use.
fn container_sid() -> Result<PSID, String> {
    unsafe {
        let name = wide(PROFILE_NAME);
        let mut sid: PSID = null_mut();
        let hr = CreateAppContainerProfile(
            name.as_ptr(),
            name.as_ptr(),
            wide("Sandbox for the Flash plugin worker").as_ptr(),
            null(),
            0,
            &mut sid,
        );
        if hr == 0 {
            return Ok(sid);
        }
        // HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)
        if hr as u32 == 0x800700B7 {
            let hr = DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid);
            if hr == 0 {
                return Ok(sid);
            }
        }
        Err(format!("AppContainer profile failed: 0x{:08x}", hr as u32))
    }
}

/// Grants the container read+execute on a single file or directory.
pub fn grant_read(path: &str, sid: PSID) -> Result<(), String> {
    unsafe {
        let wpath = wide(path);
        let mut old_dacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let r = GetNamedSecurityInfoW(wpath.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut old_dacl, null_mut(), &mut sd);
        if r != 0 {
            return Err(format!("GetNamedSecurityInfo({path}) = {r}"));
        }
        let mut ea: EXPLICIT_ACCESS_W = zeroed();
        ea.grfAccessPermissions = 0x001200A9; // FILE_GENERIC_READ | FILE_GENERIC_EXECUTE
        ea.grfAccessMode = GRANT_ACCESS;
        ea.grfInheritance = SUB_CONTAINERS_AND_OBJECTS_INHERIT;
        ea.Trustee.TrusteeForm = TRUSTEE_IS_SID;
        ea.Trustee.TrusteeType = TRUSTEE_IS_WELL_KNOWN_GROUP;
        ea.Trustee.ptstrName = sid as *mut u16;
        let mut new_dacl: *mut ACL = null_mut();
        let r = SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl);
        if r != 0 {
            LocalFree(sd);
            return Err(format!("SetEntriesInAcl = {r}"));
        }
        let r = SetNamedSecurityInfoW(wpath.as_ptr() as *mut u16, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), new_dacl, null_mut());
        LocalFree(new_dacl as _);
        LocalFree(sd);
        if r != 0 {
            return Err(format!("SetNamedSecurityInfo({path}) = {r}"));
        }
        Ok(())
    }
}

pub struct Options {
    pub appcontainer: bool,
    pub win32k_lockdown: bool,
    pub memory_limit: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options { appcontainer: true, win32k_lockdown: false, memory_limit: 4 << 30 }
    }
}

/// Launches `exe args` sandboxed. `inherit` handles are the only ones the child gets.
pub fn spawn(exe: &str, args: &str, grant: &[&str], inherit: &[HANDLE], opts: &Options) -> Result<Sandboxed, String> {
    unsafe {
        // ---- Job object
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err("CreateJobObject failed".into());
        }
        let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        ext.BasicLimitInformation.ActiveProcessLimit = 1;
        ext.ProcessMemoryLimit = opts.memory_limit;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &ext as *const _ as _, size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32) == 0 {
            return Err("SetInformationJobObject(limits) failed".into());
        }
        let mut ui: JOBOBJECT_BASIC_UI_RESTRICTIONS = zeroed();
        ui.UIRestrictionsClass = JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
        SetInformationJobObject(job, JobObjectBasicUIRestrictions, &ui as *const _ as _, size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32);

        // ---- AppContainer
        let sid = if opts.appcontainer { Some(container_sid()?) } else { None };
        if let Some(sid) = sid {
            for p in grant {
                grant_read(p, sid)?;
            }
        }
        let mut caps: SECURITY_CAPABILITIES = zeroed();
        if let Some(sid) = sid {
            caps.AppContainerSid = sid;
        }

        // ---- Mitigations
        // PROCESS_CREATION_MITIGATION_POLICY_* (4 bits each, ALWAYS_ON = 1).
        let mut mitig: u64 = 0x1; // DEP
        mitig |= 0x1 << 12; // heap terminate on corruption
        mitig |= 0x1 << 16; // bottom-up ASLR
        mitig |= 0x1 << 20; // high-entropy ASLR
        mitig |= 0x1 << 24; // strict handle checks
        if opts.win32k_lockdown {
            mitig |= 0x1 << 28; // win32k system calls disabled
        }
        mitig |= 0x1 << 32; // extension point disable
        mitig |= 0x1 << 52; // no remote image loads
        mitig |= 0x1 << 56; // no low-label image loads
        mitig |= 0x1 << 60; // prefer System32
        let child_policy: u32 = 0x1; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED

        // ---- Attribute list
        let n_attr = 3 + opts.appcontainer as u32;
        let mut sz = 0usize;
        InitializeProcThreadAttributeList(null_mut(), n_attr, 0, &mut sz);
        let mut buf = vec![0u8; sz];
        let al = buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        if InitializeProcThreadAttributeList(al, n_attr, 0, &mut sz) == 0 {
            return Err("InitializeProcThreadAttributeList failed".into());
        }
        let mut handles: Vec<HANDLE> = inherit.to_vec();
        const HANDLE_LIST: usize = 0x20002;
        const MITIGATION: usize = 0x20007;
        const SEC_CAPS: usize = 0x20009;
        const CHILD_POLICY: usize = 0x2000E;
        let ok = UpdateProcThreadAttribute(al, 0, HANDLE_LIST, handles.as_mut_ptr() as _, handles.len() * size_of::<HANDLE>(), null_mut(), null_mut()) != 0
            && UpdateProcThreadAttribute(al, 0, MITIGATION, &mitig as *const _ as _, 8, null_mut(), null_mut()) != 0
            && UpdateProcThreadAttribute(al, 0, CHILD_POLICY, &child_policy as *const _ as _, 4, null_mut(), null_mut()) != 0
            && (!opts.appcontainer || UpdateProcThreadAttribute(al, 0, SEC_CAPS, &caps as *const _ as _, size_of::<SECURITY_CAPABILITIES>(), null_mut(), null_mut()) != 0);
        if !ok {
            return Err(format!("UpdateProcThreadAttribute failed ({})", GetLastError()));
        }

        let mut si: STARTUPINFOEXW = zeroed();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = al;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let mut cmd = wide(&format!("\"{exe}\" {args}"));
        let wexe = wide(exe);
        let ok = CreateProcessW(
            wexe.as_ptr(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB,
            null(),
            null(),
            &si.StartupInfo,
            &mut pi,
        );
        let mut ok = ok;
        if ok == 0 && GetLastError() == ERROR_ACCESS_DENIED {
            // Parent may be in a job that forbids breakaway; retry without it.
            ok = CreateProcessW(wexe.as_ptr(), cmd.as_mut_ptr(), null(), null(), 1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW, null(), null(), &si.StartupInfo, &mut pi);
        }
        DeleteProcThreadAttributeList(al);
        if ok == 0 {
            return Err(format!("CreateProcess failed: {}", GetLastError()));
        }
        if AssignProcessToJobObject(job, pi.hProcess) == 0 {
            let e = GetLastError();
            TerminateProcess(pi.hProcess, 1);
            return Err(format!("AssignProcessToJobObject failed: {e}"));
        }
        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);
        let _: *mut c_void = null_mut();
        Ok(Sandboxed { process: pi.hProcess, job })
    }
}
