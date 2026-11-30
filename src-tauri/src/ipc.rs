use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
};
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_MESSAGE: usize = 1024 * 1024;
/// Number of named-pipe instances served concurrently. The GUI opens a fresh
/// connection per request (health poll, status poll, log poll and user
/// actions overlap), so a single-instance accept loop rejects every overlapped
/// request with "pipe busy" and leaves gaps between connections where the
/// pipe name briefly does not exist — both surface as "service unavailable".
pub const PIPE_INSTANCES: u32 = 8;
#[derive(Debug, Deserialize)]
pub struct Request {
    pub protocol_version: u32,
    pub request_id: String,
    pub command: String,
    #[serde(default)]
    pub payload: Value,
    /// Optional GUI identity. Clients that predate this field simply omit it.
    #[serde(default)]
    pub client_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub protocol_version: u32,
    pub request_id: String,
    pub ok: bool,
    pub data: Option<Value>,
    pub error: Option<ErrorBody>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}
pub fn response(req: &Request, data: Value) -> Response {
    Response {
        protocol_version: PROTOCOL_VERSION,
        request_id: req.request_id.clone(),
        ok: true,
        data: Some(data),
        error: None,
    }
}
pub fn error(req: &Request, code: &str, message: impl Into<String>) -> Response {
    Response {
        protocol_version: PROTOCOL_VERSION,
        request_id: req.request_id.clone(),
        ok: false,
        data: None,
        error: Some(ErrorBody {
            code: code.into(),
            message: message.into(),
        }),
    }
}
pub fn read_request<R: BufRead>(reader: &mut R) -> Result<Request, String> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(|e| e.to_string())?;
        if buf.is_empty() {
            if line.is_empty() {
                return Err("eof".into());
            }
            break;
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if line.len() + take > MAX_MESSAGE {
                reader.consume(take);
                return Err("message_too_large".into());
            }
            line.extend_from_slice(&buf[..take]);
            reader.consume(take);
            break;
        }
        let len = buf.len();
        if line.len() + len > MAX_MESSAGE {
            reader.consume(len);
            return Err("message_too_large".into());
        }
        line.extend_from_slice(buf);
        reader.consume(len);
    }
    let request: Request =
        serde_json::from_slice(&line).map_err(|e| format!("invalid_request: {e}"))?;
    if request.protocol_version != PROTOCOL_VERSION
        || request.request_id.trim().is_empty()
        || request.command.trim().is_empty()
    {
        return Err("invalid_request: invalid protocol_version, request_id, or command".into());
    }
    Ok(request)
}
pub fn write_response<W: Write>(writer: &mut W, response: &Response) -> Result<(), String> {
    let bytes = serde_json::to_vec(response).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MESSAGE {
        return Err("response_too_large".into());
    }
    writer
        .write_all(&bytes)
        .and_then(|_| writer.write_all(b"\n"))
        .and_then(|_| writer.flush())
        .map_err(|e| e.to_string())
}
// No idempotency cache: the client mints a fresh UUID request_id per call, so
// a cache could never hit — it would only accumulate every response (including
// multi-megabyte log reads) for the life of the service process.
#[cfg(windows)]
mod windows_security {
    use super::{MAX_MESSAGE, PIPE_INSTANCES};
    use std::{
        fs::File,
        mem::size_of,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle},
        },
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, LocalFree, HANDLE, INVALID_HANDLE_VALUE},
        Security::Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            ConvertStringSidToSidW, SDDL_REVISION_1,
        },
        Security::{
            GetTokenInformation, TokenGroups, TokenUser, TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
                PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }
    fn winerr(ctx: &str) -> String {
        format!("{ctx}: Windows error {}", unsafe { GetLastError() })
    }
    struct LocalAlloc(*mut core::ffi::c_void);
    impl Drop for LocalAlloc {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }
    fn sid_string(sid: *mut core::ffi::c_void) -> Result<String, String> {
        let mut text = core::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(winerr("convert SID"));
        }
        let mut n = 0;
        unsafe {
            while *text.add(n) != 0 {
                n += 1;
            }
        }
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, n) });
        unsafe {
            LocalFree(text as *mut core::ffi::c_void);
        }
        Ok(value)
    }
    pub fn validate_sid(sid: &str) -> Result<(), String> {
        let mut parsed = core::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(wide(sid).as_ptr(), &mut parsed) } == 0 {
            return Err(winerr("invalid interactive user SID"));
        }
        unsafe {
            LocalFree(parsed as *mut core::ffi::c_void);
        }
        Ok(())
    }
    pub fn create_pipe(sid: &str) -> Result<File, String> {
        validate_sid(sid)?;
        let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;BA)(A;;GA;;;SY)", sid);
        let mut descriptor = core::ptr::null_mut();
        let mut len = 0;
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                &mut len,
            )
        } == 0
        {
            return Err(winerr("create named pipe security descriptor"));
        }
        let _descriptor = LocalAlloc(descriptor);
        let attrs = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = unsafe {
            CreateNamedPipeW(
                wide(r"\\.\pipe\EasyTierService").as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_INSTANCES,
                MAX_MESSAGE as u32,
                MAX_MESSAGE as u32,
                0,
                &attrs,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(winerr("create named pipe"));
        }
        Ok(unsafe { File::from_raw_handle(handle as _) })
    }
    pub fn connect(pipe: &File) -> Result<(), String> {
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle() as HANDLE, core::ptr::null_mut()) } == 0
            && unsafe { GetLastError() } != 535
        {
            return Err(winerr("wait for named pipe client"));
        }
        Ok(())
    }
    pub fn allowed(pipe: &File, configured_sid: &str) -> Result<bool, String> {
        let mut pid = 0;
        if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } == 0 {
            return Err(winerr("get client PID"));
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process == 0 {
            return Err(winerr("open client process"));
        }
        let mut token = 0;
        let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
        unsafe {
            CloseHandle(process);
        }
        if ok == 0 {
            return Err(winerr("open client token"));
        }
        let result = token_allowed(token, configured_sid);
        unsafe {
            CloseHandle(token);
        }
        result
    }
    fn token_allowed(token: HANDLE, configured_sid: &str) -> Result<bool, String> {
        let mut needed = 0;
        unsafe {
            GetTokenInformation(token, TokenUser, core::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(winerr("query token user size"));
        }
        let mut buf = vec![0u8; needed as usize];
        if unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, needed, &mut needed)
        } == 0
        {
            return Err(winerr("query token user"));
        }
        let user_sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        let user_text = sid_string(user_sid)?;
        if user_text == configured_sid || user_text == "S-1-5-32-544" || user_text == "S-1-5-18" {
            return Ok(true);
        }
        let mut expected = core::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(wide(configured_sid).as_ptr(), &mut expected) } == 0 {
            return Err(winerr("parse configured SID"));
        }
        let match_user = unsafe { windows_sys::Win32::Security::EqualSid(user_sid, expected) != 0 };
        unsafe {
            LocalFree(expected);
        }
        if match_user {
            return Ok(true);
        }
        let mut needed = 0;
        unsafe {
            GetTokenInformation(token, TokenGroups, core::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Ok(false);
        }
        let mut groups_buf = vec![0u8; needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenGroups,
                groups_buf.as_mut_ptr() as _,
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(winerr("query token groups"));
        }
        let groups = unsafe { &*(groups_buf.as_ptr() as *const TOKEN_GROUPS) };
        for i in 0..groups.GroupCount as usize {
            let group = unsafe { &*groups.Groups.as_ptr().add(i) };
            let mut text = core::ptr::null_mut();
            if unsafe { ConvertSidToStringSidW(group.Sid, &mut text) } == 0 {
                return Err(winerr("convert group SID"));
            }
            let mut n = 0;
            unsafe {
                while *text.add(n) != 0 {
                    n += 1;
                }
            }
            let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, n) });
            unsafe {
                LocalFree(text as *mut core::ffi::c_void);
            }
            if value == configured_sid || value == "S-1-5-32-544" || value == "S-1-5-18" {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(windows)]
pub fn serve<F>(handler: F, interactive_sid: &str) -> Result<(), String>
where
    F: Fn(Request) -> Response + Send + Sync + 'static,
{
    windows_security::validate_sid(interactive_sid)?;
    let handler = std::sync::Arc::new(handler);
    // One accept loop per pipe instance: each loop re-creates its instance
    // immediately after the previous client disconnects, and up to
    // PIPE_INSTANCES clients can be served (or waiting to connect) at once.
    let mut threads = Vec::new();
    for _ in 0..PIPE_INSTANCES {
        let handler = handler.clone();
        let sid = interactive_sid.to_string();
        threads.push(std::thread::spawn(move || loop {
            let mut pipe = match windows_security::create_pipe(&sid) {
                Ok(pipe) => pipe,
                // Transient (e.g. the previous instance handle is not fully
                // released yet): retry instead of taking IPC down for good.
                Err(_) => {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
            };
            if windows_security::connect(&pipe).is_err() {
                continue;
            }
            if !windows_security::allowed(&pipe, &sid).unwrap_or(false) {
                continue;
            }
            let mut reader = BufReader::new(&mut pipe);
            loop {
                match read_request(&mut reader) {
                    Ok(req) => {
                        let resp = handler(req);
                        if write_response(reader.get_mut(), &resp).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }));
    }
    for thread in threads {
        let _ = thread.join();
    }
    Ok(())
}
#[cfg(not(windows))]
pub fn serve<F>(_handler: F) -> Result<(), String>
where
    F: FnMut(Request) -> Response,
{
    Err("Named Pipe IPC is only available on Windows".into())
}
