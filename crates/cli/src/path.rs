//! Setup's part of the `rufin` command: a terminal finds `rufin` through the user's `Path`,
//! and the installer has this program put its folder there and take it out again.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::process::ExitCode;

use windows_registry::{CURRENT_USER, Type};

/// Carries out `--path-add FOLDER` or `--path-remove FOLDER`; `None` for any other arguments.
pub(crate) fn command(mut arguments: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let add = match arguments.next()?.to_str()? {
        "--path-add" => true,
        "--path-remove" => false,
        _ => return None,
    };
    let changed = arguments
        .next()
        .and_then(|folder| folder.into_string().ok())
        .ok_or_else(|| "a folder is required".to_owned())
        .and_then(|folder| change(&folder, add).map_err(|error| error.to_string()));
    Some(match changed {
        Ok(true) => {
            announce();
            ExitCode::SUCCESS
        }
        Ok(false) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(
                io::stderr().lock(),
                "Could not change the user's Path: {error}"
            );
            ExitCode::FAILURE
        }
    })
}

/// Lists `folder` in the user's `Path` or takes it out, and says whether that changed it.
/// Every other entry stays as written, and so does the value's kind.
fn change(folder: &str, add: bool) -> windows_registry::Result<bool> {
    // ERROR_FILE_NOT_FOUND as the registry reports it.
    const NO_VALUE: i32 = 0x8007_0002_u32.cast_signed();
    let key = CURRENT_USER.create("Environment")?;
    let (path, kind) = match key.get_value("Path") {
        Ok(value) => {
            let kind = value.ty();
            (String::try_from(value)?, kind)
        }
        Err(error) if error.code().0 == NO_VALUE => (String::new(), Type::ExpandString),
        Err(error) => return Err(error),
    };
    let named = |entry: &str| entry.trim_end_matches('\\').to_lowercase();
    let folder = folder.trim_end_matches('\\');
    let listed = |entry: &&str| named(entry) == named(folder);
    if path.split(';').any(|entry| listed(&entry)) == add {
        return Ok(false);
    }
    let path = if !add {
        path.split(';')
            .filter(|entry| !listed(entry))
            .collect::<Vec<_>>()
            .join(";")
    } else if path.is_empty() {
        folder.to_owned()
    } else {
        format!("{};{folder}", path.trim_end_matches(';'))
    };
    if kind == Type::ExpandString {
        key.set_expand_string("Path", path)?;
    } else {
        key.set_string("Path", path)?;
    }
    Ok(true)
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageTimeoutW(
        window: isize,
        message: u32,
        wparam: usize,
        lparam: *const u16,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
}

/// Tells the programs that are running, the one that starts terminals among them, that the
/// environment changed; they read `Path` again.
fn announce() {
    const EVERY_WINDOW: isize = 0xffff;
    const SETTING_CHANGE: u32 = 0x001a;
    const SKIP_HUNG: u32 = 0x0002;
    let area = "Environment\0".encode_utf16().collect::<Vec<_>>();
    // SAFETY: `area` is a terminated string that lives through the call, and the result
    // pointer may be null.
    unsafe {
        SendMessageTimeoutW(
            EVERY_WINDOW,
            SETTING_CHANGE,
            0,
            area.as_ptr(),
            SKIP_HUNG,
            5000,
            std::ptr::null_mut(),
        );
    }
}
