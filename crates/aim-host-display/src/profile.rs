//! An opt-in, fixed physical device display shared by guest-init and aim-display.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Frame {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub screen_x: u32,
    pub screen_y: u32,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub density: u32,
    pub xdpi: f64,
    pub ydpi: f64,
    pub title: Option<String>,
    pub frame: Option<Frame>,
    pub corner_radius: f64,
}

pub fn read(path: &Path) -> Result<Profile, String> {
    let data = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Profile::parse(&data).map_err(|e| format!("{}: {e}", path.display()))
}

fn integer(props: &mut BTreeMap<&str, &str>, key: &str, min: u32, max: u32) -> Result<u32, String> {
    props
        .remove(key)
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| (min..=max).contains(v))
        .ok_or_else(|| format!("{key} must be an integer in {min}..={max}"))
}

impl Profile {
    pub fn parse(data: &str) -> Result<Self, String> {
        let mut props = BTreeMap::new();
        for (i, line) in data.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| format!("expected key=value on line {}", i + 1))?;
            if props.insert(key.trim(), value.trim()).is_some() {
                return Err(format!("duplicate key {key}"));
            }
        }
        let width = integer(&mut props, "width", 1, 16384)?;
        let height = integer(&mut props, "height", 1, 16384)?;
        let density = integer(&mut props, "density", 1, 65535)?;
        let mut dpi = |key| {
            props
                .remove(key)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0. && *v <= 100000.)
                .ok_or_else(|| format!("{key} must be positive finite dpi"))
        };
        let xdpi = dpi("xdpi")?;
        let ydpi = dpi("ydpi")?;
        let frame = if let Some(path) = props.remove("frame") {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("frame requires an absolute image path".into());
            }
            let w = integer(&mut props, "frame_width", width, 32768)?;
            let h = integer(&mut props, "frame_height", height, 32768)?;
            let x = integer(&mut props, "screen_x", 0, w - width)?;
            let y = integer(&mut props, "screen_y", 0, h - height)?;
            Some(Frame {
                path,
                width: w,
                height: h,
                screen_x: x,
                screen_y: y,
            })
        } else {
            None
        };
        let title = props.remove("title").map(str::to_string);
        let corner_radius = props
            .remove("corner_radius")
            .unwrap_or("0")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && (0.0..=f64::from(width.min(height)) / 2.).contains(v))
            .ok_or_else(|| "invalid corner_radius".to_string())?;
        if let Some(key) = props.keys().next() {
            return Err(format!("unknown key {key}"));
        }
        Ok(Self {
            width,
            height,
            density,
            xdpi,
            ydpi,
            title,
            frame,
            corner_radius,
        })
    }

    pub fn outer_size(&self) -> (f64, f64) {
        self.frame
            .as_ref()
            .map_or((self.width.into(), self.height.into()), |f| {
                (f.width.into(), f.height.into())
            })
    }

    /// Center the frame in a Cocoa view. Return the scale and the artwork and screen rectangles
    /// in points, with the origin at the bottom left just as AppKit expects.
    pub fn layout(&self, view_width: f64, view_height: f64) -> (f64, [f64; 4], [f64; 4]) {
        let (w, h) = self.outer_size();
        let scale = (view_width / w).min(view_height / h);
        let left = (view_width - w * scale) / 2.;
        let bottom = (view_height - h * scale) / 2.;
        let (x, y) = self
            .frame
            .as_ref()
            .map_or((0., 0.), |f| (f.screen_x.into(), f.screen_y.into()));
        (
            scale,
            [left, bottom, w * scale, h * scale],
            [
                left + x * scale,
                bottom + (h - y - f64::from(self.height)) * scale,
                f64::from(self.width) * scale,
                f64::from(self.height) * scale,
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: &str = "width=720\nheight=1600\ndensity=300\nxdpi=310.5\nydpi=311\n";

    #[test]
    fn guest_pixels_and_density_do_not_follow_the_window_scale() {
        let phone = Profile::parse(PHONE).unwrap();
        assert_eq!((phone.width, phone.height, phone.density), (720, 1600, 300));
        assert_eq!((phone.xdpi, phone.ydpi), (310.5, 311.0));
        let (scale, outer, inner) = phone.layout(600., 800.);
        assert_eq!(scale, 0.5);
        assert_eq!(outer, [120., 0., 360., 800.]);
        assert_eq!(inner, outer);
    }

    #[test]
    fn artwork_uses_top_left_offsets_in_a_bottom_left_view() {
        let phone = Profile::parse(&format!(
            "{PHONE}frame=/frame.png\nframe_width=800\nframe_height=1760\nscreen_x=30\nscreen_y=60"
        ))
        .unwrap();
        let (_, outer, inner) = phone.layout(400., 880.);
        assert_eq!(outer, [0., 0., 400., 880.]);
        assert_eq!(inner, [15., 50., 360., 800.]);
    }

    #[test]
    fn malformed_profiles_are_rejected_before_display_setup() {
        for invalid in [
            PHONE.replace("width=720", "width=0"),
            PHONE.replace("density=300", "density=0"),
            PHONE.replace("310.5", "NaN"),
            format!("{PHONE}width=100"),
            format!("{PHONE}corner_radius=361"),
            format!("{PHONE}screen_y=1"),
            format!(
                "{PHONE}frame=/frame.png\nframe_width=800\nframe_height=1760\nscreen_x=81\nscreen_y=60"
            ),
        ] {
            assert!(Profile::parse(&invalid).is_err(), "{invalid}");
        }
    }
}
