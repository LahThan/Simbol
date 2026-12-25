//! Files dragged onto the open island: for the shelf, or to be converted.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::core::{Ref, Result, implement};

use super::News;
use crate::clipboard::dragout;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::taskbar::drop::dropped_files;
use crate::tools;
use crate::tools::convert::kind_of;

/// Which of the two tabs that take files there are.
static SHELF: AtomicBool = AtomicBool::new(false);
static TOOLS: AtomicBool = AtomicBool::new(false);

pub fn set_tabs(shelf: bool, tools: bool) {
    SHELF.store(shelf, Ordering::Relaxed);
    TOOLS.store(tools, Ordering::Relaxed);
}

#[implement(IDropTarget)]
struct Target {
    tx: EventSender,
    /// What is dragged can be used, and converted.
    good: AtomicBool,
    convert: AtomicBool,
    x: AtomicI32,
    y: AtomicI32,
}

/// The files stay where they are: never a move.
fn taken(allowed: DROPEFFECT) -> DROPEFFECT {
    if allowed.0 & DROPEFFECT_COPY.0 != 0 { DROPEFFECT_COPY } else { DROPEFFECT(allowed.0 & DROPEFFECT_LINK.0) }
}

impl Target_Impl {
    fn set(&self, effect: *mut DROPEFFECT) {
        // SAFETY: OLE passes a valid effect for the call (checked anyway).
        if let Some(e) = unsafe { effect.as_mut() } {
            *e = if self.good.load(Ordering::Relaxed) { taken(*e) } else { DROPEFFECT_NONE };
        }
    }

    /// Says where it is, when it has moved (OLE asks all the time).
    fn over(&self, pt: &POINTL, first: bool) {
        let x = self.x.swap(pt.x, Ordering::Relaxed);
        let y = self.y.swap(pt.y, Ordering::Relaxed);
        let moved = first || (x, y) != (pt.x, pt.y);
        if moved && self.good.load(Ordering::Relaxed) && SHELF.load(Ordering::Relaxed) {
            self.tx.send(AppEvent::Shelf(News::Over { x: pt.x, y: pt.y, convert: self.convert.load(Ordering::Relaxed) }));
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        // Our own drags (a clipboard card, a file of the shelf) start over the island.
        let files = if dragout::running() { Vec::new() } else { data.as_ref().map(dropped_files).unwrap_or_default() };
        let convert = TOOLS.load(Ordering::Relaxed) && files.iter().any(|f| kind_of(f).is_some());
        let shelf = SHELF.load(Ordering::Relaxed);
        self.convert.store(convert, Ordering::Relaxed);
        self.good.store(convert || (shelf && !files.is_empty()), Ordering::Relaxed);
        if convert && !shelf {
            self.tx.send(AppEvent::Tool(tools::News::DragIn));
        }
        self.over(pt, true);
        self.set(effect);
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.over(pt, false);
        self.set(effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.tx.send(AppEvent::Shelf(News::Left));
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.set(effect);
        if !self.good.load(Ordering::Relaxed) {
            return Ok(());
        }
        let files = data.as_ref().map(dropped_files).unwrap_or_default();
        self.tx.send(if SHELF.load(Ordering::Relaxed) {
            AppEvent::Shelf(News::Dropped { files, x: pt.x, y: pt.y, convert: self.convert.load(Ordering::Relaxed) })
        } else {
            AppEvent::Tool(tools::News::Files(files))
        });
        Ok(())
    }
}

/// Lets the island take files.
pub fn accept(hwnd: HWND, tx: EventSender) {
    let (good, convert) = (AtomicBool::new(false), AtomicBool::new(false));
    let target: IDropTarget = Target { tx, good, convert, x: AtomicI32::new(0), y: AtomicI32::new(0) }.into();
    if let Err(e) = unsafe { RegisterDragDrop(hwnd, &target) } {
        log::debug(&format!("island: no drops: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Ole::DROPEFFECT_MOVE;

    #[test]
    fn a_dropped_file_is_never_moved() {
        assert_eq!(taken(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK), DROPEFFECT_COPY);
        assert_eq!(taken(DROPEFFECT_MOVE | DROPEFFECT_LINK), DROPEFFECT_LINK);
        assert_eq!(taken(DROPEFFECT_MOVE), DROPEFFECT_NONE);
    }
}
