//! The headless display advertises no native UI and opens no windows.
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use aim_host_display::{screen, unixsock, wire};
use aim_hostcall::display::{Connect, Event, Windows, event, mode};

struct Server(Child, std::path::PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.0.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                self.0.kill().unwrap();
                self.0.wait().unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&self.1);
    }
}

fn request(link: &UnixStream, op: u32, id: u64, flag: u32) {
    wire::send(
        link.as_fd(),
        wire::bytes(&wire::Request {
            op,
            id,
            flag,
            ..Default::default()
        }),
        None,
    )
    .unwrap();
}

fn has_metal() -> bool {
    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut std::ffi::c_void;
    }
    // Buffer import uses the same Metal device as the visible display.
    if unsafe { MTLCreateSystemDefaultDevice() }.is_null() {
        aim_paths::skip("no Metal device for headless scanout buffer import");
        return false;
    }
    true
}

fn start(
    socket: &std::path::Path,
    hz: Option<&str>,
    profile: Option<&std::path::Path>,
) -> (Server, UnixStream, Connect) {
    // The display server's input directories go beside its socket.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aim-display"));
    cmd.args(["--mode", "headless", "--size", "64x48", "--socket"])
        .arg(socket);
    if let Some(hz) = hz {
        cmd.args(["--refresh-rate", hz]);
    }
    if let Some(path) = profile {
        cmd.arg("--phone-profile").arg(path);
    }
    let child = cmd.stdout(Stdio::piped()).spawn().unwrap();
    let mut server = Server(child, socket.to_owned());
    let mut banner = [0; 32];
    server
        .0
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut banner)
        .unwrap();
    assert!(
        !socket.with_extension("h264").exists(),
        "unexpected video listener"
    );
    let link: UnixStream = unixsock::connect(socket).unwrap().into();
    link.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    request(&link, wire::OP_HELLO, wire::VERSION, 0);
    let info = wire::recv_record::<Connect>(link.as_fd()).unwrap().unwrap();
    (server, link, info)
}

#[test]
fn headless_display_has_no_windows_or_native_ui() {
    if !has_metal() {
        return;
    }
    let scratch = aim_paths::Scratch::new("aim-headless");
    let socket = scratch.join("s");
    let (server, _link, info) = start(&socket, None, None);
    assert_eq!(
        (info.width, info.height, info.mode),
        (64, 48, mode::HEADLESS)
    );
    assert_eq!(info.vsync_period_ns, 1_000_000_000 / 60);
    for op in [
        wire::OP_WINDOWS,
        wire::OP_NOTIFICATIONS,
        wire::OP_MEDIA,
        wire::OP_SHELL,
        wire::OP_TEXT_INPUT,
    ] {
        let mut ui = UnixStream::connect(&socket).unwrap();
        ui.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        request(&ui, op, wire::VERSION, 0);
        let answer = if op == wire::OP_WINDOWS {
            wire::recv_record::<Windows>(ui.as_fd())
                .unwrap()
                .unwrap()
                .mode
        } else {
            wire::recv_record::<u32>(ui.as_fd()).unwrap().unwrap()
        };
        assert_eq!(answer, mode::HEADLESS);
        assert_eq!(
            ui.read(&mut [0]).unwrap(),
            0,
            "UI bridge remained open: {op}"
        );
    }
    assert_eq!(screen::covered(server.0.id() as i32, 0.0, 0.0), None);
}

#[test]
fn headless_clock_advertises_and_delivers_the_requested_period() {
    if !has_metal() {
        return;
    }
    for (rate, hz) in [
        (None, 60),
        (Some("60"), 60),
        (Some("90"), 90),
        (Some("120"), 120),
    ] {
        let scratch = aim_paths::Scratch::new("aim-headless");
        let (_server, link, info) = start(&scratch.join("s"), rate, None);
        let period = 1_000_000_000 / hz;
        assert_eq!(info.vsync_period_ns, period as u64);
        request(&link, wire::OP_SET_VSYNC, 0, 1);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut previous = None;
        let mut matched = 0;
        let mut intervals = Vec::new();
        while matched < 3 && Instant::now() < deadline {
            let tick = wire::recv_record::<Event>(link.as_fd()).unwrap().unwrap();
            assert_eq!(tick.kind, event::VSYNC);
            assert_eq!(tick.period_ns, period);
            if let Some(last) = previous.replace(tick.timestamp_ns) {
                let delta: i64 = tick.timestamp_ns - last;
                assert!(delta > 0, "{hz} Hz: timestamps did not advance");
                intervals.push(delta);
                if (delta - period).abs() < 1_000_000 {
                    matched += 1;
                }
            }
        }
        // A delayed wake skips refreshes. Require multiple real one-period
        // intervals so a clock running at a fixed divisor still fails.
        assert_eq!(matched, 3, "{hz} Hz: intervals in ns: {intervals:?}");
    }
}

#[test]
fn refresh_rate_rejects_invalid_values_and_physical_displays() {
    for (mode, rate) in [
        ("headless", "0"),
        ("headless", "1001"),
        ("headless", "90.5"),
        ("headless", "-1"),
        ("device", "90"),
        ("windows", "120"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_aim-display"))
            .args(["--socket", "unused", "--mode", mode, "--refresh-rate", rate])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--refresh-rate"));
    }
}

#[test]
fn the_profile_sets_physical_size_and_dpi_without_overriding_the_clock() {
    if !has_metal() {
        return;
    }
    let scratch = aim_paths::Scratch::new("aim-profile");
    let path = scratch.join("phone.ini");
    std::fs::write(
        &path,
        "width=720\nheight=1600\ndensity=300\nxdpi=310.5\nydpi=311\n",
    )
    .unwrap();
    let (_server, _link, info) = start(&scratch.join("s"), Some("120"), Some(&path));
    assert_eq!((info.width, info.height), (720, 1600));
    assert_eq!((info.dpi_x_milli, info.dpi_y_milli), (310_500, 311_000));
    assert_eq!(info.vsync_period_ns, 1_000_000_000 / 120);

    let output = Command::new(env!("CARGO_BIN_EXE_aim-display"))
        .arg("--probe-profile-layout")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
