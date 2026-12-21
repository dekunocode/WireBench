use std::ffi::{CString, c_char};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::{Library, Symbol};

use super::{VISA_MAX_RESPONSE_BYTES, VisaBackend, VisaDllStatus, VisaError, VisaSession};

type ViStatus = i32;
type ViSession = u32;
type ViObject = u32;
type ViFindList = u32;
type ViUInt32 = u32;
type ViAttr = u32;
type ViAttrState = usize;

const VI_SUCCESS: ViStatus = 0;
const VI_SUCCESS_TERM_CHAR: ViStatus = 0x3FFF_0005;
const VI_SUCCESS_MAX_CNT: ViStatus = 0x3FFF_0006;
const VI_ERROR_RSRC_NFOUND: ViStatus = 0xBFFF_0011u32 as i32;
const VI_ERROR_TMO: ViStatus = 0xBFFF_0015u32 as i32;
const VI_ATTR_TMO_VALUE: ViAttr = 0x3FFF_001A;
const VI_FIND_BUFLEN: usize = 256;

type FnViOpenDefaultRM = unsafe extern "system" fn(*mut ViSession) -> ViStatus;
type FnViFindRsrc = unsafe extern "system" fn(
    ViSession,
    *const c_char,
    *mut ViFindList,
    *mut ViUInt32,
    *mut c_char,
) -> ViStatus;
type FnViFindNext = unsafe extern "system" fn(ViFindList, *mut c_char) -> ViStatus;
type FnViOpen = unsafe extern "system" fn(
    ViSession,
    *const c_char,
    ViUInt32,
    ViUInt32,
    *mut ViSession,
) -> ViStatus;
type FnViClose = unsafe extern "system" fn(ViObject) -> ViStatus;
type FnViSetAttribute = unsafe extern "system" fn(ViObject, ViAttr, ViAttrState) -> ViStatus;
type FnViWrite =
    unsafe extern "system" fn(ViSession, *const u8, ViUInt32, *mut ViUInt32) -> ViStatus;
type FnViRead =
    unsafe extern "system" fn(ViSession, *mut u8, ViUInt32, *mut ViUInt32) -> ViStatus;
type FnViStatusDesc = unsafe extern "system" fn(ViObject, ViStatus, *mut c_char) -> ViStatus;

struct VisaApi {
    _lib: Library,
    vi_open_default_rm: FnViOpenDefaultRM,
    vi_find_rsrc: FnViFindRsrc,
    vi_find_next: FnViFindNext,
    vi_open: FnViOpen,
    vi_close: FnViClose,
    vi_set_attribute: FnViSetAttribute,
    vi_write: FnViWrite,
    vi_read: FnViRead,
    vi_status_desc: Option<FnViStatusDesc>,
}

// Safety: Function pointers live as long as `_lib` inside `Arc<VisaApi>`,
// and VISA C API calls are thread-safe per session / RM handle.
unsafe impl Send for VisaApi {}
unsafe impl Sync for VisaApi {}

fn c_buf_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

unsafe fn load_symbol<T: Copy>(lib: &Library, path: &Path, name: &[u8]) -> Result<T, String> {
    let sym: Symbol<T> = unsafe { lib.get(name) }.map_err(|e| {
        format!(
            "{} missing symbol {}: {e}",
            path.display(),
            c_buf_to_string(name)
        )
    })?;
    Ok(*sym)
}

impl VisaApi {
    fn load(path: &Path) -> Result<Self, String> {
        unsafe {
            let lib = Library::new(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let vi_open_default_rm = load_symbol(&lib, path, b"viOpenDefaultRM\0")?;
            let vi_find_rsrc = load_symbol(&lib, path, b"viFindRsrc\0")?;
            let vi_find_next = load_symbol(&lib, path, b"viFindNext\0")?;
            let vi_open = load_symbol(&lib, path, b"viOpen\0")?;
            let vi_close = load_symbol(&lib, path, b"viClose\0")?;
            let vi_set_attribute = load_symbol(&lib, path, b"viSetAttribute\0")?;
            let vi_write = load_symbol(&lib, path, b"viWrite\0")?;
            let vi_read = load_symbol(&lib, path, b"viRead\0")?;
            let vi_status_desc: Option<FnViStatusDesc> = lib
                .get::<FnViStatusDesc>(b"viStatusDesc\0")
                .ok()
                .map(|s| *s);

            Ok(Self {
                _lib: lib,
                vi_open_default_rm,
                vi_find_rsrc,
                vi_find_next,
                vi_open,
                vi_close,
                vi_set_attribute,
                vi_write,
                vi_read,
                vi_status_desc,
            })
        }
    }

    fn describe_status(&self, obj: ViObject, status: ViStatus) -> String {
        if let Some(desc_fn) = self.vi_status_desc {
            let mut buf = [0u8; 512];
            let rc = unsafe { desc_fn(obj, status, buf.as_mut_ptr().cast::<c_char>()) };
            if rc >= 0 {
                let text = c_buf_to_string(&buf).trim().to_string();
                if !text.is_empty() {
                    return format!("[0x{:08X}] {text}", status as u32);
                }
            }
        }
        format!("[0x{:08X}]", status as u32)
    }
}

#[derive(Debug, Clone)]
pub struct CandidatePath {
    pub path: PathBuf,
    pub source: &'static str,
}

/// Builds the runtime DLL search list in strict priority order:
/// 1. User-configured DLL path
/// 2. System32\visa64.dll
/// 3. Registry (IVI Foundation\VISA & vendors) + standard IVI/vendor directories + OS loader fallback
pub fn build_visa_dll_candidates(custom_path: &str) -> Vec<CandidatePath> {
    let mut candidates = Vec::new();
    let mut push_unique = |path: PathBuf, source: &'static str| {
        if !candidates
            .iter()
            .any(|c: &CandidatePath| c.path.to_string_lossy().eq_ignore_ascii_case(&path.to_string_lossy()))
        {
            candidates.push(CandidatePath { path, source });
        }
    };

    let custom = custom_path.trim();
    if !custom.is_empty() {
        push_unique(PathBuf::from(custom), "User configured");
    }

    let sys_root = std::env::var_os("SYSTEMROOT")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    push_unique(sys_root.join("System32").join("visa64.dll"), "System32");

    for reg_path in query_registry_visa_dll_paths() {
        push_unique(reg_path, "Windows Registry (IVI/Vendor)");
    }

    let program_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let ivi_root = program_files.join("IVI Foundation").join("VISA").join("Win64");

    for rel in [
        r"Bin\visa64.dll",
        r"agvisa\agbin\visa64.dll",
        r"ktvisa\ktbin\visa64.dll",
        r"NIvisa\visa64.dll",
        r"RSVisa\RsVisa64.dll",
    ] {
        push_unique(ivi_root.join(rel), "Standard IVI/Vendor path");
    }

    push_unique(PathBuf::from("visa64.dll"), "OS DLL search path");
    candidates
}

#[cfg(windows)]
fn query_registry_visa_dll_paths() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    const SUBKEYS: &[&str] = &[
        r"SOFTWARE\IVI Foundation\VISA",
        r"SOFTWARE\IVI Foundation\VISA\CurrentVersion",
        r"SOFTWARE\WOW6432Node\IVI Foundation\VISA",
        r"SOFTWARE\National Instruments\NI-VISA\CurrentVersion",
        r"SOFTWARE\Keysight\IO Libraries Suite\CurrentVersion",
        r"SOFTWARE\Agilent\IO Libraries Suite\CurrentVersion",
    ];
    const VALUE_NAMES: &[&str] = &[
        "VisaDllPath",
        "BinDir",
        "InstallDir",
        "InstallPath",
        "SharedComponentsDir",
        "Path",
    ];

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let mut found = Vec::new();
    for subkey in SUBKEYS {
        let subkey_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
        };
        if rc.is_err() {
            continue;
        }

        for value_name in VALUE_NAMES {
            let val_w = to_wide(value_name);
            let mut val_type = REG_VALUE_TYPE(0);
            let mut buf = vec![0u8; 1024];
            let mut len = buf.len() as u32;
            let qrc = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(val_w.as_ptr()),
                    None,
                    Some(&mut val_type),
                    Some(buf.as_mut_ptr()),
                    Some(&mut len),
                )
            };
            if qrc.is_ok()
                && len >= 2
                && (val_type == REG_SZ || val_type == REG_EXPAND_SZ)
            {
                let u16_len = (len as usize / 2).min(buf.len() / 2);
                let wide: Vec<u16> = buf[..u16_len * 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c))
                    .take_while(|&w| w != 0)
                    .collect();
                let raw = String::from_utf16_lossy(&wide).trim().to_string();
                if raw.is_empty() {
                    continue;
                }
                let p = PathBuf::from(&raw);
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
                {
                    found.push(p);
                } else {
                    found.push(p.join("visa64.dll"));
                    found.push(p.join("Bin").join("visa64.dll"));
                    found.push(p.join("Win64").join("Bin").join("visa64.dll"));
                }
            }
        }
        let _ = unsafe { RegCloseKey(hkey) };
    }
    found
}

#[cfg(not(windows))]
fn query_registry_visa_dll_paths() -> Vec<PathBuf> {
    Vec::new()
}

pub struct NativeVisaBackend {
    api: Option<Arc<VisaApi>>,
    status: VisaDllStatus,
}

impl NativeVisaBackend {
    pub fn discover(custom_dll_path: &str) -> Self {
        let candidates = build_visa_dll_candidates(custom_dll_path);
        let mut searched = Vec::with_capacity(candidates.len());
        let mut last_error = String::new();

        for candidate in candidates {
            let is_bare_name = candidate.path.components().count() == 1;
            searched.push(candidate.path.clone());
            if !is_bare_name && !candidate.path.exists() {
                if candidate.source == "User configured" {
                    last_error = format!("Configured DLL not found: {}", candidate.path.display());
                }
                continue;
            }
            match VisaApi::load(&candidate.path) {
                Ok(api) => {
                    return Self {
                        api: Some(Arc::new(api)),
                        status: VisaDllStatus::Loaded {
                            path: candidate.path,
                            source: candidate.source.into(),
                        },
                    };
                }
                Err(err) => {
                    last_error = err;
                }
            }
        }

        if last_error.is_empty() {
            last_error = "Install NI-VISA / Keysight IO Libraries Suite, select visa64.dll manually, or switch to Mock VISA.".into();
        }

        Self {
            api: None,
            status: VisaDllStatus::NotFound {
                searched,
                last_error,
            },
        }
    }

    fn require_api(&self) -> Result<&Arc<VisaApi>, VisaError> {
        self.api
            .as_ref()
            .ok_or_else(|| VisaError::DriverMissing(self.status.detail_text()))
    }
}

impl VisaBackend for NativeVisaBackend {
    fn status(&self) -> VisaDllStatus {
        self.status.clone()
    }

    fn find_resources(&self) -> Result<Vec<String>, VisaError> {
        let api = self.require_api()?;
        let mut rm: ViSession = 0;
        let rc = unsafe { (api.vi_open_default_rm)(&mut rm) };
        if rc < 0 {
            return Err(VisaError::Io(format!(
                "viOpenDefaultRM failed {}",
                api.describe_status(0, rc)
            )));
        }

        let expr = CString::new("?*").unwrap();
        let mut find_list: ViFindList = 0;
        let mut ret_cnt: ViUInt32 = 0;
        let mut desc_buf = [0u8; VI_FIND_BUFLEN];
        let rc = unsafe {
            (api.vi_find_rsrc)(
                rm,
                expr.as_ptr(),
                &mut find_list,
                &mut ret_cnt,
                desc_buf.as_mut_ptr().cast::<c_char>(),
            )
        };

        let mut resources = Vec::new();
        if rc == VI_ERROR_RSRC_NFOUND {
            unsafe { (api.vi_close)(rm) };
            return Ok(resources);
        }
        if rc < 0 {
            let msg = api.describe_status(rm, rc);
            unsafe { (api.vi_close)(rm) };
            return Err(VisaError::Io(format!("viFindRsrc failed {msg}")));
        }

        if ret_cnt > 0 {
            let first = c_buf_to_string(&desc_buf);
            if !first.is_empty() {
                resources.push(first);
            }
            for _ in 1..ret_cnt {
                desc_buf.fill(0);
                let next_rc =
                    unsafe { (api.vi_find_next)(find_list, desc_buf.as_mut_ptr().cast::<c_char>()) };
                if next_rc < 0 {
                    break;
                }
                let item = c_buf_to_string(&desc_buf);
                if !item.is_empty() {
                    resources.push(item);
                }
            }
        }

        unsafe {
            if find_list != 0 {
                (api.vi_close)(find_list);
            }
            (api.vi_close)(rm);
        }
        Ok(resources)
    }

    fn open(&self, resource: &str, timeout_ms: u32) -> Result<Box<dyn VisaSession>, VisaError> {
        let resource = resource.trim();
        if resource.is_empty() {
            return Err(VisaError::InvalidResource("VISA resource string is empty.".into()));
        }
        let api = Arc::clone(self.require_api()?);
        let rsrc_c = CString::new(resource)
            .map_err(|_| VisaError::InvalidResource("Resource contains NUL byte.".into()))?;

        let mut rm: ViSession = 0;
        let rc = unsafe { (api.vi_open_default_rm)(&mut rm) };
        if rc < 0 {
            return Err(VisaError::Io(format!(
                "viOpenDefaultRM failed {}",
                api.describe_status(0, rc)
            )));
        }

        let mut session: ViSession = 0;
        let rc = unsafe { (api.vi_open)(rm, rsrc_c.as_ptr(), 0, timeout_ms, &mut session) };
        if rc < 0 {
            let msg = api.describe_status(rm, rc);
            unsafe { (api.vi_close)(rm) };
            return Err(VisaError::Io(format!("viOpen({resource}) failed {msg}")));
        }

        let _ = unsafe {
            (api.vi_set_attribute)(session, VI_ATTR_TMO_VALUE, timeout_ms as ViAttrState)
        };

        Ok(Box::new(NativeVisaSession {
            api,
            rm,
            session,
            resource: resource.to_string(),
        }))
    }
}

struct NativeVisaSession {
    api: Arc<VisaApi>,
    rm: ViSession,
    session: ViSession,
    resource: String,
}

impl VisaSession for NativeVisaSession {
    fn resource(&self) -> &str {
        &self.resource
    }

    fn set_timeout_ms(&mut self, timeout_ms: u32) -> Result<(), VisaError> {
        let rc = unsafe {
            (self.api.vi_set_attribute)(self.session, VI_ATTR_TMO_VALUE, timeout_ms as ViAttrState)
        };
        if rc < 0 {
            return Err(VisaError::Io(format!(
                "viSetAttribute(TMO) failed {}",
                self.api.describe_status(self.session, rc)
            )));
        }
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, VisaError> {
        if data.is_empty() {
            return Ok(0);
        }
        let len = ViUInt32::try_from(data.len())
            .map_err(|_| VisaError::Io("VISA write payload exceeds 4 GiB limit.".into()))?;
        let mut ret_cnt: ViUInt32 = 0;
        let rc = unsafe { (self.api.vi_write)(self.session, data.as_ptr(), len, &mut ret_cnt) };
        if rc == VI_ERROR_TMO {
            return Err(VisaError::Timeout);
        }
        if rc < 0 {
            return Err(VisaError::Io(format!(
                "viWrite failed {}",
                self.api.describe_status(self.session, rc)
            )));
        }
        Ok((ret_cnt as usize).min(data.len()))
    }

    fn read(&mut self) -> Result<Vec<u8>, VisaError> {
        let mut response = Vec::new();
        let mut chunk = [0u8; 4096];

        loop {
            let remaining = VISA_MAX_RESPONSE_BYTES.saturating_sub(response.len());
            if remaining == 0 {
                return Err(VisaError::Io(
                    "VISA response exceeded 1 MiB safety limit.".into(),
                ));
            }
            let req = chunk.len().min(remaining) as ViUInt32;
            let mut ret_cnt: ViUInt32 = 0;
            let rc = unsafe { (self.api.vi_read)(self.session, chunk.as_mut_ptr(), req, &mut ret_cnt) };
            if rc == VI_ERROR_TMO {
                return if response.is_empty() {
                    Err(VisaError::Timeout)
                } else {
                    Ok(response)
                };
            }
            if rc < 0 {
                return Err(VisaError::Io(format!(
                    "viRead failed {}",
                    self.api.describe_status(self.session, rc)
                )));
            }
            let count = (ret_cnt as usize).min(req as usize);
            response.extend_from_slice(&chunk[..count]);
            if rc == VI_SUCCESS || rc == VI_SUCCESS_TERM_CHAR || rc != VI_SUCCESS_MAX_CNT || count == 0
            {
                return Ok(response);
            }
        }
    }
}

impl Drop for NativeVisaSession {
    fn drop(&mut self) {
        unsafe {
            (self.api.vi_close)(self.session);
            (self.api.vi_close)(self.rm);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_search_order_prioritizes_custom_then_system32_then_ivi() {
        let candidates = build_visa_dll_candidates(r"C:\CustomVendor\visa64.dll");
        assert!(candidates.len() >= 4);
        assert_eq!(candidates[0].source, "User configured");
        assert_eq!(
            candidates[0].path,
            PathBuf::from(r"C:\CustomVendor\visa64.dll")
        );
        assert_eq!(candidates[1].source, "System32");
        assert!(
            candidates[1]
                .path
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(r"\system32\visa64.dll")
        );
        assert!(candidates.iter().skip(2).any(|c| c.source == "Standard IVI/Vendor path"));
    }

    #[test]
    fn missing_custom_dll_falls_back_cleanly_without_panic() {
        let missing = r"C:\__WireBench_NonExistent_Path__\visa64.dll";
        let backend = NativeVisaBackend::discover(missing);
        match backend.status() {
            VisaDllStatus::NotFound { searched, .. } => {
                assert_eq!(searched[0], PathBuf::from(missing));
                assert!(matches!(
                    backend.find_resources(),
                    Err(VisaError::DriverMissing(_))
                ));
            }
            VisaDllStatus::Loaded { path, .. } => {
                // Valid on machines where System32/IVI visa64.dll actually exists!
                assert_ne!(path, PathBuf::from(missing));
            }
            VisaDllStatus::Mock => panic!("Native backend should never report Mock status"),
        }
    }

    #[test]
    fn c_buf_to_string_handles_missing_nul_and_embedded_nul() {
        assert_eq!(c_buf_to_string(b"USB0::INSTR\0garbage"), "USB0::INSTR");
        assert_eq!(c_buf_to_string(b"NO_NUL_TERMINATOR"), "NO_NUL_TERMINATOR");
        assert_eq!(c_buf_to_string(b"\0ignored"), "");
        assert_eq!(c_buf_to_string(b""), "");
    }
}
