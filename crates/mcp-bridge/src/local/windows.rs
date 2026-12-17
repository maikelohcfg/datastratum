use crate::{private, state_digest};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

pub(crate) type ServerSocket = NamedPipeServer;
pub(crate) type ClientSocket = NamedPipeClient;
#[derive(Clone)]
pub struct Endpoint(String);
fn user_sid(process: HANDLE) -> io::Result<String> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(private());
        }
        let _token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        if size < size_of::<TOKEN_USER>() as u32 || size > 16384 {
            return Err(private());
        }
        // TOKEN_USER and the embedded SID must remain pointer-aligned and alive through conversion.
        let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ) == 0
        {
            return Err(private());
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut s = null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return Err(private());
        }
        let mut len = 0;
        while *s.add(len) != 0 {
            len += 1;
        }
        let value = String::from_utf16(std::slice::from_raw_parts(s, len)).map_err(|_| private());
        LocalFree(s.cast());
        value
    }
}
fn verify(handle: HANDLE, client: bool) -> io::Result<()> {
    unsafe {
        let mut pid = 0;
        let ok = if client {
            GetNamedPipeClientProcessId(handle, &mut pid)
        } else {
            GetNamedPipeServerProcessId(handle, &mut pid)
        };
        if ok == 0 || pid == 0 {
            return Err(private());
        }
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc.is_null() {
            return Err(private());
        }
        let _process = OwnedHandle::from_raw_handle(proc);
        if user_sid(proc)? == user_sid(GetCurrentProcess())? {
            Ok(())
        } else {
            Err(private())
        }
    }
}
impl Endpoint {
    pub fn for_state(state: &Path) -> io::Result<Self> {
        let sid = user_sid(unsafe { GetCurrentProcess() })?;
        Ok(Self(format!(
            r"\\.\pipe\DataStratum-MCP-{}-{}",
            sid,
            state_digest(state)?
        )))
    }
    pub(crate) async fn connect(&self) -> io::Result<ClientSocket> {
        let socket = ClientOptions::new().open(&self.0)?;
        verify(socket.as_raw_handle(), false)?;
        Ok(socket)
    }
    fn instance(&self, first: bool) -> io::Result<ServerSocket> {
        // Protected DACL with a single explicit allow ACE for the current account.
        let sddl = format!("D:P(A;;GA;;;{})", user_sid(unsafe { GetCurrentProcess() })?);
        let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut descriptor = null_mut();
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let result = ServerOptions::new()
                .reject_remote_clients(true)
                .first_pipe_instance(first)
                .create_with_security_attributes_raw(
                    &self.0,
                    (&mut sa as *mut SECURITY_ATTRIBUTES).cast(),
                );
            LocalFree(descriptor);
            result
        }
    }
}
pub(crate) struct Listener {
    endpoint: Endpoint,
    next: NamedPipeServer,
}
impl Listener {
    pub(crate) fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        Ok(Self {
            endpoint: endpoint.clone(),
            next: endpoint.instance(true)?,
        })
    }
    pub(crate) async fn accept(&mut self) -> io::Result<ServerSocket> {
        if let Err(error) = self.next.connect().await {
            // A client that failed on this instance can leave it unusable.
            // Never wait on it again: replace it, then report the error.
            self.next = self.endpoint.instance(false)?;
            return Err(error);
        }
        let next = self.endpoint.instance(false)?;
        let socket = std::mem::replace(&mut self.next, next);
        verify(socket.as_raw_handle(), true)?;
        Ok(socket)
    }
}
