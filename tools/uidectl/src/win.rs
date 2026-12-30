//! Integración con Win32 únicamente para el host de desarrollo.
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::{fs::OpenOptions, io, path::Path, process::Child};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::JobObjects::*,
};

pub struct Info {
    pub volume: u64,
    pub index: u64,
    pub links: u64,
    pub change: i64,
    pub write: i64,
}

// El identificador y ChangeTime distinguen reemplazos con igual tamaño y mtime.
// No seguir junctions ni enlaces al medir el árbol.
pub fn file_info(path: &Path) -> Option<Info> {
    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut id = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: f vive durante ambas consultas y cada buffer tiene el tamaño de su tipo.
    unsafe {
        if GetFileInformationByHandle(f.as_raw_handle(), &mut id) == 0
            || GetFileInformationByHandleEx(
                f.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
        {
            return None;
        }
    }
    Some(Info {
        volume: id.dwVolumeSerialNumber.into(),
        index: (u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow),
        links: id.nNumberOfLinks.into(),
        change: basic.ChangeTime,
        write: basic.LastWriteTime,
    })
}

// Kill-on-close también funciona cuando la terminal acaba sin enviar Ctrl+C.
pub fn job(child: &Child) -> io::Result<OwnedHandle> {
    // SAFETY: sólo adoptamos un handle válido, sin herencia. El hijo permanece
    // vivo durante la asignación y el guard conserva el último handle del job.
    unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owned = OwnedHandle::from_raw_handle(h);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            h,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(h, child.as_raw_handle()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(owned)
    }
}

// DACL protegida sin herencia. OW corresponde al propietario del archivo.
pub fn private(path: &Path) -> Result<(), String> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut sd = std::ptr::null_mut();
    // SAFETY: ambas cadenas terminan en NUL. LocalFree libera el descriptor
    // de ConvertStringSecurityDescriptor incluso si SetFileSecurity falla.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            windows_sys::w!("D:P(A;;FA;;;OW)"),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        let failed = SetFileSecurityW(
            name.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd,
        ) == 0;
        let error = io::Error::last_os_error();
        LocalFree(sd);
        if failed {
            return Err(format!("permisos de {}: {error}", path.display()));
        }
    }
    Ok(())
}
