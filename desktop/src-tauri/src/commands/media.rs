//! Attached files the window's own browser cannot play. Chromium is built
//! without the patented H.264 and AAC formats, so on a Mac most MP4 videos
//! and M4A sounds would not play (Safari's engine, used before, had them).
//! macOS decodes both: a sound is converted once to a format Chromium has,
//! and a video plays in the system's own player, laid over the window.
//!
//! Elsewhere these commands refuse, and the window plays the file itself.
//! Only files a peko keeps can be named, as for every attachment.

use serde::Deserialize;

/// Where the page wants the player, in CSS pixels from the window's top
/// left, and the size of the page those pixels belong to.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    page_width: f64,
    page_height: f64,
}

/// `place` in a view of `size`, whose origin is its bottom left unless it is
/// `flipped`: x, y, width, height.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn in_view(place: Place, size: (f64, f64), flipped: bool) -> (f64, f64, f64, f64) {
    let scale = |view: f64, page: f64| if page > 0.0 { view / page } else { 1.0 };
    let (sx, sy) = (
        scale(size.0, place.page_width),
        scale(size.1, place.page_height),
    );
    let (width, height) = (place.width.max(0.0) * sx, place.height.max(0.0) * sy);
    let top = place.y * sy;
    let y = if flipped { top } else { size.1 - top - height };
    (place.x * sx, y, width, height)
}

/// Whether a file starts as MP4 and QuickTime files do. The system's player
/// picks a reader by content, and some kinds (a playlist) name files
/// elsewhere, which a peko's attachment must not make this computer fetch.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn starts_as_mp4(head: &[u8]) -> bool {
    head.get(4..8).is_some_and(|kind| {
        [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"]
            .iter()
            .any(|k| kind == *k)
    })
}

/// The path of a copy of a sound that the window can play.
#[tauri::command]
pub async fn sound_convert(app: tauri::AppHandle, path: String) -> Result<String, String> {
    platform::sound_convert(app, path).await
}

/// Play a video over the window. `id` grows with every player the window
/// opens, so a late open cannot outlive its close.
#[tauri::command]
pub async fn video_open(
    window: tauri::WebviewWindow,
    id: u64,
    path: String,
    place: Place,
) -> Result<(), String> {
    platform::video_open(window, id, path, place).await
}

/// Move the player as the window changes size.
#[tauri::command]
pub async fn video_place(window: tauri::WebviewWindow, id: u64, place: Place) {
    platform::video_place(&window, id, place);
}

/// Stop the player and take it away.
#[tauri::command]
pub async fn video_close(window: tauri::WebviewWindow, id: u64) {
    platform::video_close(&window, id);
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::Place;

    const NOT_HERE: &str = "the window plays files itself on this system";

    pub async fn sound_convert(_: tauri::AppHandle, _: String) -> Result<String, String> {
        Err(NOT_HERE.into())
    }
    pub async fn video_open(
        _: tauri::WebviewWindow,
        _: u64,
        _: String,
        _: Place,
    ) -> Result<(), String> {
        Err(NOT_HERE.into())
    }
    pub fn video_place(_: &tauri::WebviewWindow, _: u64, _: Place) {}
    pub fn video_close(_: &tauri::WebviewWindow, _: u64) {}
}

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::RefCell;
    use std::hash::{Hash, Hasher};
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSEvent, NSEventMask, NSResponder, NSView};
    use objc2_av_foundation::{
        AVAssetReferenceRestrictions, AVPlayer, AVPlayerItem, AVURLAsset,
        AVURLAssetReferenceRestrictionsKey,
    };
    use objc2_av_kit::{AVPlayerView, AVPlayerViewControlsStyle};
    use objc2_foundation::{NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString, NSURL};
    use tauri::{Emitter, Manager};

    use super::Place;
    use crate::commands::attachments::kept_file;

    /// Far longer than the largest attachment takes.
    const CONVERT_TIMEOUT: Duration = Duration::from_secs(60);
    const ESCAPE: u16 = 53;

    /// Converted sounds, for this run of the app: cleared the first time it
    /// needs one.
    fn converted_dir() -> Result<&'static Path, String> {
        static DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();
        DIR.get_or_init(|| {
            use std::os::unix::fs::DirBuilderExt;
            let dir = std::env::temp_dir().join("peko-converted-sounds");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|e| e.to_string())?;
            Ok(dir)
        })
        .as_deref()
        .map_err(Clone::clone)
    }

    pub async fn sound_convert(app: tauri::AppHandle, path: String) -> Result<String, String> {
        let file = kept_file(&path)?;
        let meta = std::fs::metadata(&file).map_err(|e| e.to_string())?;
        let mut key = std::hash::DefaultHasher::new();
        (&file, meta.len(), meta.modified().ok()).hash(&mut key);
        let out = converted_dir()?.join(format!("{:016x}.flac", key.finish()));
        if !out.exists() {
            // Written beside and moved into place, so a half-written file
            // is never played.
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let part = out.with_extension(format!("{}.part", NEXT.fetch_add(1, Ordering::Relaxed)));
            // 16-bit FLAC: nothing lost, about half the size of a WAV.
            let run = tokio::process::Command::new("/usr/bin/afconvert")
                .args(["-f", "flac", "-d", "flac/1"])
                .arg(&file)
                .arg(&part)
                .kill_on_drop(true)
                .output();
            let done = tokio::time::timeout(CONVERT_TIMEOUT, run)
                .await
                .map_err(|_| "converting the sound took too long".to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            let moved = match done {
                Ok(o) if o.status.success() => {
                    std::fs::rename(&part, &out).map_err(|e| e.to_string())
                }
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
                Err(e) => Err(e),
            };
            if let Err(e) = moved {
                let _ = std::fs::remove_file(&part);
                return Err(format!("this sound couldn't be converted: {e}"));
            }
        }
        app.asset_protocol_scope()
            .allow_file(&out)
            .map_err(|e| e.to_string())?;
        Ok(out.display().to_string())
    }

    /// The player on screen, if any. Lives on the main thread.
    struct Showing {
        id: u64,
        view: Retained<AVPlayerView>,
        player: Retained<AVPlayer>,
        /// Hears Escape, which the page does not get while the player has
        /// the keyboard.
        keys: Option<Retained<AnyObject>>,
        /// What had the keyboard before.
        before: Option<Retained<NSResponder>>,
    }

    impl Drop for Showing {
        fn drop(&mut self) {
            unsafe {
                self.player.pause();
                self.view.setPlayer(None);
                if let Some(keys) = &self.keys {
                    NSEvent::removeMonitor(keys);
                }
            }
            if let Some(window) = self.view.window() {
                window.makeFirstResponder(self.before.as_deref());
            }
            self.view.removeFromSuperview();
        }
    }

    thread_local! {
        static SHOWING: RefCell<Option<Showing>> = const { RefCell::new(None) };
    }

    /// The newest player closed.
    static CLOSED: AtomicU64 = AtomicU64::new(0);

    fn frame(place: Place, over: &NSView) -> NSRect {
        let size = over.bounds().size;
        let (x, y, width, height) =
            super::in_view(place, (size.width, size.height), over.isFlipped());
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    fn asset(file: &Path) -> Retained<AVURLAsset> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&file.display().to_string()));
        let limit = NSNumber::new_usize(AVAssetReferenceRestrictions::ForbidAll.0);
        unsafe {
            let options = NSDictionary::from_slices(
                &[AVURLAssetReferenceRestrictionsKey],
                &[&*limit as &AnyObject],
            );
            AVURLAsset::URLAssetWithURL_options(&url, Some(&options))
        }
    }

    pub async fn video_open(
        window: tauri::WebviewWindow,
        id: u64,
        path: String,
        place: Place,
    ) -> Result<(), String> {
        let file = kept_file(&path)?;
        // Reading the file's index can take a moment: off the main thread.
        let file = tokio::task::spawn_blocking(move || {
            let mut head = [0; 8];
            let read = std::fs::File::open(&file).and_then(|mut f| f.read_exact(&mut head));
            let plays =
                read.is_ok() && super::starts_as_mp4(&head) && unsafe { asset(&file).isPlayable() };
            plays.then_some(file)
        })
        .await
        .map_err(|e| e.to_string())?
        .ok_or("this Mac can't play this video")?;

        let (tell, told) = tokio::sync::oneshot::channel();
        let over = window.clone();
        window
            .run_on_main_thread(move || {
                let _ = tell.send(show(&over, id, &file, place));
            })
            .map_err(|e| e.to_string())?;
        told.await.map_err(|e| e.to_string())?
    }

    fn show(
        window: &tauri::WebviewWindow,
        id: u64,
        file: &Path,
        place: Place,
    ) -> Result<(), String> {
        if id <= CLOSED.load(Ordering::SeqCst) {
            return Ok(());
        }
        let main = MainThreadMarker::new().ok_or("not on the main thread")?;
        let over = window
            .ns_view()
            .map_err(|e| e.to_string())?
            .cast::<NSView>();
        // The window's own view; it outlives this call, which is on the main
        // thread, where windows close.
        let over = unsafe { over.as_ref() }.ok_or("the window has no view")?;
        // One at a time.
        drop(SHOWING.take());

        let (view, player) = unsafe {
            let item = AVPlayerItem::playerItemWithAsset(&asset(file), main);
            let player = AVPlayer::playerWithPlayerItem(Some(&item), main);
            let view = AVPlayerView::initWithFrame(AVPlayerView::alloc(main), frame(place, over));
            view.setControlsStyle(AVPlayerViewControlsStyle::Floating);
            view.setShowsFullScreenToggleButton(true);
            view.setPlayer(Some(&player));
            (view, player)
        };
        over.addSubview(&view);
        let before = over.window().and_then(|w| {
            let before = w.firstResponder();
            w.makeFirstResponder(Some(&view));
            before
        });

        let app = window.app_handle().clone();
        let watched = view.clone();
        let on_key = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let key = unsafe { event.as_ref() };
            // Full screen is another window, where Escape leaves full screen.
            let here = key.window(MainThreadMarker::from(&*watched)) == watched.window();
            if key.keyCode() == ESCAPE && here {
                let _ = app.emit("video-escape", id);
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        let keys = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &on_key)
        };
        unsafe { player.play() };
        SHOWING.set(Some(Showing {
            id,
            view,
            player,
            keys,
            before,
        }));
        Ok(())
    }

    pub fn video_place(window: &tauri::WebviewWindow, id: u64, place: Place) {
        let _ = window.run_on_main_thread(move || {
            SHOWING.with_borrow(|showing| {
                let Some(showing) = showing.as_ref().filter(|s| s.id == id) else {
                    return;
                };
                if let Some(over) = unsafe { showing.view.superview() } {
                    showing.view.setFrame(frame(place, &over));
                }
            });
        });
    }

    pub fn video_close(window: &tauri::WebviewWindow, id: u64) {
        CLOSED.fetch_max(id, Ordering::SeqCst);
        let _ = window.run_on_main_thread(move || {
            let gone = SHOWING.with_borrow_mut(|showing| showing.take_if(|s| s.id <= id));
            drop(gone);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: Place = Place {
        x: 100.0,
        y: 50.0,
        width: 400.0,
        height: 300.0,
        page_width: 1200.0,
        page_height: 800.0,
    };

    #[test]
    fn a_player_lands_where_the_page_asked() {
        // A Mac view counts up from the bottom.
        assert_eq!(
            in_view(PLACE, (1200.0, 800.0), false),
            (100.0, 450.0, 400.0, 300.0)
        );
        assert_eq!(
            in_view(PLACE, (1200.0, 800.0), true),
            (100.0, 50.0, 400.0, 300.0)
        );
        // A zoomed page has fewer CSS pixels than the window has points.
        assert_eq!(
            in_view(PLACE, (2400.0, 1600.0), true),
            (200.0, 100.0, 800.0, 600.0)
        );
    }

    #[test]
    fn only_mp4_and_quicktime_files_reach_the_player() {
        assert!(starts_as_mp4(b"\0\0\0\x20ftypisom"));
        assert!(starts_as_mp4(b"\0\0\0\x08wide"));
        assert!(!starts_as_mp4(b"#EXTM3U\nhttps://example.com/a.ts"));
        assert!(!starts_as_mp4(b""));
    }
}
