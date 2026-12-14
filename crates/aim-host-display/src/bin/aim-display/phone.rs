//! The device profile's AppKit container. Metal and evdev share the inner view.
use crate::objc::{
    CGRect, CGSize, Id, Sel, class, class_addMethod, nsstring, objc_allocateClassPair,
    objc_registerClassPair, sel,
};
use aim_host_display::profile::Profile;
use std::{cell::RefCell, ffi::c_void, ptr};

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithURL(url: *const c_void, options: *const c_void) -> *const c_void;
    fn CGImageSourceCreateImageAtIndex(
        source: *const c_void,
        index: usize,
        options: *const c_void,
    ) -> *const c_void;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(obj: *const c_void);
}

struct Layout {
    root: Id,
    screen: Id,
    metal: Id,
    art: Id,
    profile: Profile,
}
thread_local! { static WINDOW: RefCell<Option<Layout>> = const { RefCell::new(None) }; }

fn rect([x, y, w, h]: [f64; 4]) -> CGRect {
    CGRect {
        x,
        y,
        size: CGSize {
            width: w,
            height: h,
        },
    }
}

fn resize(layout: &Layout) {
    let bounds = send!(layout.root, c"bounds" => CGRect);
    let (scale, art, screen) = layout.profile.layout(bounds.size.width, bounds.size.height);
    let tx = class(c"CATransaction");
    send!(tx, c"begin" => ());
    send!(tx, c"setDisableActions:" => (), bool = true);
    send!(layout.screen, c"setFrame:" => (), CGRect = rect(screen));
    send!(layout.metal, c"setCornerRadius:" => (), f64 = layout.profile.corner_radius * scale);
    // AppKit can reset a layer's drawableSize while adjusting its view. Android's buffers
    // always retain their physical pixel count, independently of window backing scale.
    send!(layout.metal, c"setDrawableSize:" => (), CGSize = CGSize {
        width: layout.profile.width.into(), height: layout.profile.height.into(),
    });
    if !layout.art.is_null() {
        send!(layout.art, c"setFrame:" => (), CGRect = rect(art));
    }
    send!(tx, c"commit" => ());
}

extern "C" fn resize_subviews(view: Id, _: Sel, _: CGSize) {
    WINDOW.with_borrow(|slot| {
        if let Some(layout) = slot
            && layout.root == view
        {
            resize(layout);
        }
    });
}

fn root_view(bounds: CGRect) -> Id {
    // One device-mode window per server, on AppKit's main thread. The manual layout
    // owns the one subview and one independent artwork layer throughout a live resize.
    let cls = unsafe {
        let cls =
            objc_allocateClassPair(class(c"NSView"), c"AIMFixedDeviceProfileView".as_ptr(), 0);
        class_addMethod(
            cls,
            sel(c"resizeSubviewsWithOldSize:"),
            resize_subviews as *const c_void,
            c"v@:{CGSize=dd}".as_ptr(),
        );
        objc_registerClassPair(cls);
        cls
    };
    let view = send!(cls, c"alloc" => Id);
    send!(view, c"initWithFrame:" => Id, CGRect = bounds)
}

fn art_layer(profile: &Profile) -> Result<Id, String> {
    let Some(frame) = &profile.frame else {
        return Ok(ptr::null_mut());
    };
    let path = frame
        .path
        .to_str()
        .ok_or_else(|| "device artwork path is not UTF-8".to_string())?;
    let url = send!(class(c"NSURL"), c"fileURLWithPath:" => Id, Id = nsstring(path));
    // ImageIO decodes the original RGBA pixels. Each created CF object is released after
    // the layer retains the decoded image. The sublayer does not participate in NSView hit testing.
    let image = unsafe {
        let source = CGImageSourceCreateWithURL(url, ptr::null_mut());
        if source.is_null() {
            return Err(format!("cannot open device artwork {path}"));
        }
        let image = CGImageSourceCreateImageAtIndex(source, 0, ptr::null_mut());
        CFRelease(source);
        if image.is_null() {
            return Err(format!("cannot decode device artwork {path}"));
        }
        let size = (CGImageGetWidth(image), CGImageGetHeight(image));
        if size != (frame.width as usize, frame.height as usize) {
            CFRelease(image);
            return Err(format!(
                "device artwork {path} is {}x{}, expected {}x{}",
                size.0, size.1, frame.width, frame.height
            ));
        }
        image
    };
    let art = send!(class(c"CALayer"), c"layer" => Id);
    send!(art, c"setContents:" => (), *const c_void = image);
    // setContents: retained our decoded CGImage.
    unsafe {
        CFRelease(image);
    }
    send!(art, c"setContentsGravity:" => (), Id = nsstring("resize"));
    send!(art, c"setZPosition:" => (), f64 = 10.);
    Ok(art)
}

pub fn container(bounds: CGRect, screen: Id, metal: Id, profile: &Profile) -> Result<Id, String> {
    let root = root_view(bounds);
    let art = art_layer(profile)?;
    send!(root, c"setWantsLayer:" => (), bool = true);
    send!(root, c"addSubview:" => (), Id = screen);
    send!(metal, c"setMasksToBounds:" => (), bool = profile.corner_radius > 0.);
    if !art.is_null() {
        let layer = send!(root, c"layer" => Id);
        send!(layer, c"addSublayer:" => (), Id = art);
    }
    let layout = Layout {
        root,
        screen,
        metal,
        art,
        profile: profile.clone(),
    };
    resize(&layout);
    WINDOW.with_borrow_mut(|slot| *slot = Some(layout));
    Ok(root)
}

/// The AppKit scene's actual frames, including a fixed Metal drawable regardless of window scaling.
/// Reading these from the NSViews and CALayers also exercises AppKit's resize callback in an offscreen probe.
pub fn report() {
    WINDOW.with_borrow(|slot| if let Some(l) = slot {
        let r = send!(l.root, c"bounds" => CGRect);
        let v = send!(l.screen, c"frame" => CGRect);
        let a = if l.art.is_null() { CGRect::default() } else { send!(l.art, c"frame" => CGRect) };
        let d = send!(l.metal, c"drawableSize" => CGSize);
        let rad = send!(l.metal, c"cornerRadius" => f64);
        eprintln!("aim-display: profile AppKit points outer={:.3}x{:.3} screen={:.3},{:.3},{:.3},{:.3} art={:.3},{:.3},{:.3},{:.3} radius={:.3} drawable={:.0}x{:.0}", r.size.width,r.size.height,v.x,v.y,v.size.width,v.size.height,a.x,a.y,a.size.width,a.size.height,rad,d.width,d.height);
    });
}

/// Exercise real AppKit view layout and hit testing without creating a window, a transport,
/// or an Android process. Used to verify the phone geometry on hosts with a locked display.
pub fn probe(path: &std::path::Path) -> Result<(), String> {
    let profile = aim_host_display::profile::read(path)?;
    let _pool = crate::objc::Pool::new();
    let _app = send!(class(c"NSApplication"), c"sharedApplication" => Id);
    let device = crate::metal::device();
    if device.is_null() {
        return Err("no Metal device".into());
    }
    let (w, h) = profile.outer_size();
    let bounds = rect([0., 0., w / 2., h / 2.]);
    let screen = crate::input::view(bounds);
    let metal =
        crate::window::metal_layer(device, profile.width, profile.height, 2., "resizeAspect");
    send!(screen, c"setLayer:" => (), Id = metal);
    send!(screen, c"setWantsLayer:" => (), bool = true);
    let root = container(bounds, screen, metal, &profile)?;
    for (width, height) in [(w / 2., h / 2.), (600., 500.), (303.75, 811.5)] {
        send!(root, c"setFrameSize:" => (), CGSize = CGSize {width,height});
        report();
        let (_, _, s) = profile.layout(width, height);
        let expected = rect(s);
        let actual = send!(screen, c"frame" => CGRect);
        let close = |a: f64, b: f64| (a - b).abs() < 0.01;
        if !close(actual.x, expected.x)
            || !close(actual.y, expected.y)
            || !close(actual.size.width, expected.size.width)
            || !close(actual.size.height, expected.size.height)
        {
            return Err(format!(
                "AppKit screen frame {actual:?} differs from {expected:?}"
            ));
        }
        let point = crate::objc::CGPoint {
            x: actual.x + actual.size.width * 0.25,
            y: actual.y + actual.size.height * 0.75,
        };
        let hit = send!(root, c"hitTest:" => Id, crate::objc::CGPoint = point);
        if hit != screen {
            return Err("device screen lost AppKit hit test through artwork".into());
        }
        let local = send!(screen, c"convertPoint:fromView:" => crate::objc::CGPoint, crate::objc::CGPoint = point, Id = root);
        let xy = aim_host_display::input::translate::to_display(
            local.x,
            local.y,
            actual.size.width,
            actual.size.height,
            profile.width,
            profile.height,
        )
        .ok_or("valid touch missed display")?;
        let ex = profile.width as i32 / 4;
        let ey = profile.height as i32 / 4;
        if (xy.0 - ex).abs() > 1 || (xy.1 - ey).abs() > 1 {
            return Err(format!("unexpected Android input at {xy:?}"));
        }
        let bezel =
            send!(root, c"hitTest:" => Id, crate::objc::CGPoint = crate::objc::CGPoint{x:0.,y:0.});
        if profile.frame.is_some() && bezel == screen {
            return Err("bezel reached Android input".into());
        }
        eprintln!(
            "aim-display: offscreen hit at quarter-screen reached guest x={} y={}, bezel_hit_screen={}",
            xy.0,
            xy.1,
            bezel == screen
        );
    }
    Ok(())
}
