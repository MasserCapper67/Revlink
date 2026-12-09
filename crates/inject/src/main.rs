//! `rl-inject`: starts game processes with a hook DLL loaded before their
//! first instruction runs, and supervises them.
//!
//! This is the only part of revlink that must be a Windows program. On
//! Linux it runs inside Wine/Proton next to the game.

// The parser is only exercised by tests when built for another host.
#[cfg_attr(not(windows), allow(dead_code))]
mod plan;

#[cfg(not(windows))]
fn main() {
    eprintln!("rl-inject is a Windows program; build it with --target x86_64-pc-windows-gnu");
    eprintln!("{}", plan::USAGE);
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let plan = match plan::parse(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rl-inject: {e}\n{}", plan::USAGE);
            std::process::exit(2);
        }
    };
    match win::run(&plan) {
        Ok(code) => std::process::exit(code as i32),
        Err(e) => {
            eprintln!("rl-inject: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
mod win {
    use crate::plan::{Plan, command_line};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFullPathNameW,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx};
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CreateProcessW, CreateRemoteThread, GetExitCodeProcess, GetExitCodeThread, INFINITE,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
    };

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn last_error(what: &str) -> String {
        format!("{what} failed (Windows error {})", unsafe { GetLastError() })
    }

    struct Child {
        process: HANDLE,
        thread: HANDLE,
    }

    impl Drop for Child {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.thread);
                CloseHandle(self.process);
            }
        }
    }

    fn full_path(path: &str) -> Result<Vec<u16>, String> {
        let input = wide(path);
        let mut buf = vec![0u16; 32768];
        let len = unsafe { GetFullPathNameW(input.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), null_mut()) };
        if len == 0 || len as usize >= buf.len() {
            return Err(last_error(&format!("resolving the path {path}")));
        }
        buf.truncate(len as usize + 1);
        Ok(buf)
    }

    /// Makes the suspended `process` load one DLL through a remote thread.
    fn load_into(process: HANDLE, hook: &[u16]) -> Result<(), &'static str> {
        let bytes = std::mem::size_of_val(hook);
        let remote = unsafe { VirtualAllocEx(process, null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if remote.is_null() {
            return Err("allocating memory");
        }
        if unsafe { WriteProcessMemory(process, remote, hook.as_ptr().cast(), bytes, null_mut()) } == 0 {
            return Err("writing the hook path");
        }
        // kernel32 is mapped at the same address in every process of the
        // same architecture, so our LoadLibraryW address is valid there.
        let load_library =
            unsafe { GetProcAddress(GetModuleHandleW(wide("kernel32.dll").as_ptr()), c"LoadLibraryW".as_ptr().cast()) };
        let Some(load_library) = load_library else { return Err("finding LoadLibraryW") };
        let entry: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { std::mem::transmute(load_library) };
        let loader = unsafe { CreateRemoteThread(process, null(), 0, Some(entry), remote, 0, null_mut()) };
        if loader.is_null() {
            return Err("creating the loader thread");
        }
        let mut loaded = 0u32;
        let waited = unsafe { WaitForSingleObject(loader, INFINITE) };
        unsafe {
            GetExitCodeThread(loader, &mut loaded);
            CloseHandle(loader);
        }
        // The thread's exit code is the low half of the module handle:
        // zero means LoadLibraryW failed inside the target.
        if waited != WAIT_OBJECT_0 || loaded == 0 {
            return Err("loading the hook DLL (missing file, missing dependency or wrong architecture?)");
        }
        Ok(())
    }

    /// Opens `<REVLINK_CHILD_LOG_DIR>\<exe name>.out.log` as an inheritable
    /// handle for a child's console output. `None` when the variable is
    /// unset or the file cannot be created; the child then runs unlogged.
    fn child_log(exe: &str) -> Option<HANDLE> {
        let dir = std::env::var("REVLINK_CHILD_LOG_DIR").ok().filter(|d| !d.is_empty())?;
        let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
        let path = wide(&format!("{dir}\\{stem}.out.log"));
        let inherit = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &inherit,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        // INVALID_HANDLE_VALUE is -1.
        (!handle.is_null() && handle as isize != -1).then_some(handle)
    }

    /// Creates the process suspended, makes it load every hook, then
    /// leaves it suspended for the caller to resume.
    fn spawn_hooked(command: &[String], hooks: &[(String, Vec<u16>)]) -> Result<Child, String> {
        let name = &command[0];
        // Resolve against the working directory ourselves: the default
        // search starts in this program's own folder, not the game's.
        let application = full_path(name)?;
        let mut cmdline = wide(&command_line(command));
        let mut startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..unsafe { std::mem::zeroed() } };
        // Console output of the game's own processes is otherwise lost
        // (always under Proton); it is where they explain their errors.
        let output = child_log(name);
        if let Some(handle) = output {
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdOutput = handle;
            startup.hStdError = handle;
        }
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            CreateProcessW(
                application.as_ptr(),
                cmdline.as_mut_ptr(),
                null(),
                null(),
                i32::from(output.is_some()),
                CREATE_SUSPENDED,
                null(),
                null(),
                &startup,
                &mut info,
            )
        };
        let create_error = last_error(&format!("starting {name}"));
        if let Some(handle) = output {
            // The child holds its own copy now.
            unsafe { CloseHandle(handle) };
        }
        if ok == 0 {
            return Err(create_error);
        }
        let child = Child { process: info.hProcess, thread: info.hThread };
        for (hook_name, hook_path) in hooks {
            if let Err(what) = load_into(child.process, hook_path) {
                let message = format!("{name}, hook {hook_name}: {what} failed (Windows error {})", unsafe {
                    GetLastError()
                });
                unsafe { TerminateProcess(child.process, 1) };
                return Err(message);
            }
        }
        Ok(child)
    }

    /// A job that kills every member when this supervisor goes away, so a
    /// crash here never leaves game processes behind. Best effort.
    fn kill_on_close_job() -> HANDLE {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if !job.is_null() {
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
            }
            job
        }
    }

    pub fn run(plan: &Plan) -> Result<u32, String> {
        let hooks: Vec<(String, Vec<u16>)> =
            plan.hooks.iter().map(|h| Ok((h.clone(), full_path(h)?))).collect::<Result<_, String>>()?;
        // Programs the game starts by itself get the same hooks; our own
        // hook DLL reads this list and injects them.
        let child_hooks: Vec<String> =
            hooks.iter().map(|(_, path)| String::from_utf16_lossy(&path[..path.len() - 1])).collect();
        // SAFETY: no other thread exists yet in this process.
        unsafe { std::env::set_var("REVLINK_CHILD_HOOKS", child_hooks.join(";")) };
        let job = kill_on_close_job();
        let start = |command: &[String]| -> Result<Child, String> {
            let child = spawn_hooked(command, &hooks)?;
            unsafe {
                if !job.is_null() {
                    AssignProcessToJobObject(job, child.process);
                }
                ResumeThread(child.thread);
            }
            eprintln!("rl-inject: started {}", command[0]);
            Ok(child)
        };

        let mut helpers = Vec::new();
        let outcome = (|| {
            for command in &plan.background {
                helpers.push(start(command)?);
            }
            let main = start(&plan.foreground)?;
            let mut code = 0u32;
            unsafe {
                WaitForSingleObject(main.process, INFINITE);
                GetExitCodeProcess(main.process, &mut code);
            }
            Ok(code)
        })();
        for helper in &helpers {
            unsafe { TerminateProcess(helper.process, 0) };
        }
        outcome
    }
}
