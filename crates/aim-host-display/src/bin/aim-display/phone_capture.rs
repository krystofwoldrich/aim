//! Ask WindowServer for this process's own device window, including its rendered bezel and chrome.
//! Available on macOS 14.4 and later. No capture request spans any other process or display.
use crate::objc::{CGRect, GlobalBlock, Id, class, nsstring, release, sel, text};
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithURL(
        url: *const c_void,
        kind: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *const c_void;
    fn CGImageDestinationAddImage(dest: *const c_void, image: *const c_void, props: *const c_void);
    fn CGImageDestinationFinalize(dest: *const c_void) -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(obj: *const c_void);
}

static ID: AtomicU32 = AtomicU32::new(0);
static OUTPUT: OnceLock<PathBuf> = OnceLock::new();
pub fn set_output(path: PathBuf) {
    OUTPUT.set(path).expect("one device window");
}

pub fn set_id(id: isize) {
    if let Ok(id) = u32::try_from(id) {
        ID.store(id, Ordering::Relaxed);
    }
}

fn save(image: Id) -> Result<(), String> {
    let path = OUTPUT.get().ok_or("capture path missing")?;
    let dir = path
        .parent()
        .ok_or("absolute window capture path required")?;
    if !path.is_absolute() {
        return Err("absolute window capture path required".into());
    }
    let temp = dir.join(format!(".aim-window-{}.tmp", std::process::id()));
    let url = send!(class(c"NSURL"),c"fileURLWithPath:" => Id,Id = nsstring(temp.to_str().ok_or("capture path is not UTF-8")?));
    let format = nsstring("public.png");
    // ImageIO writes the exact CGImage supplied by ScreenCaptureKit, without reconstructing the view hierarchy.
    let success = unsafe {
        let destination = CGImageDestinationCreateWithURL(url, format, 1, ptr::null());
        if destination.is_null() {
            return Err(format!("cannot create {}", temp.display()));
        }
        CGImageDestinationAddImage(destination, image, ptr::null());
        let ok = CGImageDestinationFinalize(destination);
        CFRelease(destination);
        ok
    };
    if !success {
        let _ = std::fs::remove_file(temp);
        return Err("cannot encode window pixels".into());
    }
    std::fs::rename(temp, path).map_err(|e| e.to_string())?;
    eprintln!(
        "aim-display: WindowServer captured own device window {} to {}",
        ID.load(Ordering::Relaxed),
        path.display()
    );
    Ok(())
}

extern "C" fn image_ready(_: *const GlobalBlock, image: Id, error: Id) {
    if image.is_null() {
        eprintln!(
            "aim-display: WindowServer capture failed: {}",
            text(send!(error,c"localizedDescription" => Id))
        );
    } else if let Err(e) = save(image) {
        eprintln!("aim-display: WindowServer capture failed: {e}");
    }
}

extern "C" fn content_ready(_: *const GlobalBlock, content: Id, error: Id) {
    if content.is_null() {
        eprintln!(
            "aim-display: WindowServer current-process content failed: {}",
            text(send!(error,c"localizedDescription" => Id))
        );
        return;
    }
    let windows = send!(content,c"windows" => Id);
    let id = ID.load(Ordering::Relaxed);
    let len = send!(windows,c"count" => usize);
    let found = (0..len)
        .map(|i| send!(windows,c"objectAtIndex:" => Id,usize=i))
        .find(|w| send!(*w,c"windowID" => u32) == id);
    let Some(window) = found else {
        eprintln!("aim-display: own window {id} absent from WindowServer content ({len} windows)");
        return;
    };
    let filter = send!(class(c"SCContentFilter"),c"alloc" => Id);
    let filter = send!(filter,c"initWithDesktopIndependentWindow:" => Id,Id=window);
    let config = send!(class(c"SCStreamConfiguration"),c"new" => Id);
    let rect = send!(filter,c"contentRect" => CGRect);
    let scale = send!(filter,c"pointPixelScale" => f32) as f64;
    send!(config,c"setWidth:" => (),usize=(rect.size.width*scale).round().max(1.) as usize);
    send!(config,c"setHeight:" => (),usize=(rect.size.height*scale).round().max(1.) as usize);
    send!(config,c"setShowsCursor:" => (),bool=false);
    send!(config,c"setIgnoreShadowsSingleWindow:" => (),bool=true);
    static IMAGE: OnceLock<GlobalBlock> = OnceLock::new();
    let cb = IMAGE.get_or_init(|| GlobalBlock::new(image_ready as *const c_void));
    send!(class(c"SCScreenshotManager"),c"captureImageWithFilter:configuration:completionHandler:" => (),Id=filter,Id=config,*const GlobalBlock=cb);
    release(filter);
    release(config);
}

pub fn request() {
    if ID.load(Ordering::Relaxed) == 0 || OUTPUT.get().is_none() {
        return;
    }
    let content = class(c"SCShareableContent");
    let get = sel(c"getCurrentProcessShareableContentWithCompletionHandler:");
    if !send!(content,c"respondsToSelector:" => bool,*const c_void=get) {
        eprintln!(
            "aim-display: current-process window capture needs ScreenCaptureKit on macOS 14.4+"
        );
        return;
    }
    static CONTENT: OnceLock<GlobalBlock> = OnceLock::new();
    let cb = CONTENT.get_or_init(|| GlobalBlock::new(content_ready as *const c_void));
    send!(content,c"getCurrentProcessShareableContentWithCompletionHandler:" => (),*const GlobalBlock=cb);
}
