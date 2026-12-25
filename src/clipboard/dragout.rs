//! Dragging a clipboard item or a file of the shelf out into another app
//! (Explorer, Paint, chat).
//! A shell data object carries the formats; we only supply the drop source.

use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HGLOBAL};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DoDragDrop, IDropSource, IDropSource_Impl,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::UI::Shell::{CFSTR_PREFERREDDROPEFFECT, SHCreateDataObject};
use windows::Win32::Foundation::S_OK;
use windows::core::{BOOL, HRESULT, Result, implement};

use std::sync::atomic::{AtomicBool, Ordering};

/// Moved where that is possible; a chat or a web page still gets its copy.
pub const MOVE: DROPEFFECT = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0);

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Whether the drag going on is one of ours.
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

use super::watch::dropfiles_bytes;

/// What an item offers while dragged.
pub enum DragPayload<'a> {
    Text(&'a str),
    /// Files and saved pictures (as their PNG path).
    Files(&'a [String]),
}

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn global(data: &[u8]) -> Result<HGLOBAL> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
        let p = GlobalLock(g) as *mut u8;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(g);
        }
        Ok(g)
    }
}

fn put(obj: &IDataObject, format: u16, data: &[u8]) -> Result<()> {
    let fmt = FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: global(data)? },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    // fRelease = true: the data object now owns the memory.
    unsafe { obj.SetData(&fmt, &medium, true) }
}

/// What the place it is dropped on gets.
fn data(p: DragPayload, allowed: DROPEFFECT) -> Result<IDataObject> {
    unsafe {
        let obj: IDataObject = SHCreateDataObject(None, None, None)?;
        match p {
            DragPayload::Text(t) => {
                let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                put(&obj, CF_UNICODETEXT.0, &wide)?;
            }
            DragPayload::Files(f) => put(&obj, CF_HDROP.0, &dropfiles_bytes(f))?,
        }
        // Explorer copies to another drive unless it is told.
        let want = if allowed.0 & DROPEFFECT_MOVE.0 != 0 { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
        put(&obj, RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16, &want.0.to_le_bytes())?;
        Ok(obj)
    }
}

/// Runs the drag (a modal loop until the drop or Esc). Returns once done,
/// with what was done of the `allowed`: `None` for Esc, no effect when it was
/// refused, and also when Windows moves files by itself.
pub fn drag(p: DragPayload, allowed: DROPEFFECT) -> Result<Option<DROPEFFECT>> {
    unsafe {
        let obj = data(p, allowed)?;
        let source: IDropSource = Source.into();
        let mut effect = DROPEFFECT(0);
        RUNNING.store(true, Ordering::Relaxed);
        let done = DoDragDrop(&obj, &source, allowed, &mut effect);
        RUNNING.store(false, Ordering::Relaxed);
        done.ok()?;
        Ok((done == DRAGDROP_S_DROP).then_some(effect))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::Ole::IDropTarget;
    use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName};
    use windows::core::HSTRING;

    /// Live check (run with --ignored, `DROP_TO` = a folder to try): what
    /// Explorer does with a file of ours, dropped on a folder.
    #[test]
    #[ignore]
    fn live_explorer_copies_or_moves_as_chosen() {
        let to = std::path::PathBuf::from(std::env::var("DROP_TO").unwrap());
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(to.as_path()), None).unwrap();
            for (allowed, stays) in [(DROPEFFECT_COPY, true), (MOVE, false)] {
                let file = crate::kept::test_file(if stays { "drag-copy" } else { "drag-move" });
                std::fs::write(&file, "test").unwrap();
                let there = to.join(file.file_name().unwrap());
                let obj = data(DragPayload::Files(&[file.to_string_lossy().into_owned()]), allowed).unwrap();
                let target: IDropTarget = folder.BindToHandler(None, &BHID_SFUIObject).unwrap();
                let (at, mut effect) = (POINTL::default(), allowed);
                target.DragEnter(&obj, MK_LBUTTON, at, &mut effect).unwrap();
                println!("offered {}, shown {}", allowed.0, effect.0);
                effect = allowed;
                target.Drop(&obj, MK_LBUTTON, at, &mut effect).unwrap();
                std::thread::sleep(std::time::Duration::from_secs(2));
                println!("arrived {}, original there {}, effect {}", there.exists(), file.exists(), effect.0);
                let (arrived, left) = (there.exists(), file.exists());
                let _ = (std::fs::remove_file(&there), std::fs::remove_file(&file));
                assert_eq!((arrived, left), (true, stays));
            }
        }
    }
}
