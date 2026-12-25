//! Debug logging to the debugger output (view with DebugView). Never to disk.

use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::core::HSTRING;

pub fn debug(msg: &str) {
    unsafe { OutputDebugStringW(&HSTRING::from(format!("[simbol] {msg}\n"))) }
}
