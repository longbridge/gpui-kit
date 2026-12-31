use gpui_kit::{AppContext as _, Empty, WindowOptions};
use serde_json::Value;
use std::{
    io::Write as _,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::GENERIC_ALL,
        System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop},
    },
    core::HSTRING,
};

const CHILD: &str = "--driver-native-child";

fn run_child() {
    // Even the positive control, which deliberately activates the window, must
    // stay off the user's desktop. Attach before GPUI creates its first HWND.
    let name = HSTRING::from(format!("gpui-kit-driver-{}", std::process::id()));
    // SAFETY: The child owns the desktop for the rest of its lifetime and
    // never switches the input desktop. Windows closes the handle on exit.
    unsafe {
        let desktop = CreateDesktopW(&name, None, None, Default::default(), GENERIC_ALL.0, None)
            .expect("create private test desktop");
        SetThreadDesktop(desktop).expect("attach the test thread to its desktop");
    }

    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        cx.intercept_keystrokes(|event, window, cx| match event.keystroke.key.as_str() {
            "a" => {
                cx.activate(true);
                window.activate_window();
            }
            "n" => gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Empty))
                .detach(),
            "c" => assert!(cx.active_window().is_none(), "a window took focus"),
            _ => unreachable!(),
        })
        .detach();
        let options = WindowOptions {
            show: false,
            focus: false,
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Empty)).detach();
    });
}

fn check(foreground: bool, script: &str, expected: &[bool]) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    if foreground {
        command.env("GPUI_KIT_DRIVER_FOREGROUND", "1");
    } else {
        command.env_remove("GPUI_KIT_DRIVER_FOREGROUND");
    }
    let mut child = command
        .arg(CHILD)
        .env("GPUI_KIT_DRIVER", "stdin")
        .env_remove("GPUI_KIT_DRIVER_SIZE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            child.kill().ok();
            child.wait().ok();
            panic!("driver did not finish:\n{script}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let replies = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{replies}");
    let mut visible = Vec::new();
    assert_eq!(replies.lines().count(), script.lines().count(), "{replies}");
    for line in replies.lines() {
        let reply: Value = serde_json::from_str(line).unwrap();
        assert_eq!(reply["ok"], true, "{line}");
        if let Some(windows) = reply["windows"].as_array() {
            visible.extend(windows.iter().map(|w| w["visible"].as_bool().unwrap()));
        }
    }
    assert_eq!(visible, expected, "{script}\n{replies}");
}

pub fn main() {
    if std::env::args().nth(1).as_deref() == Some(CHILD) {
        run_child();
        return;
    }
    // GPUI posts activation to the UI executor. Give it a turn before
    // checking the window, including when it is still hidden.
    check(
        false,
        "windows\nkey a\nwait 100\nwindows\nforeground on\nwindows\nkey a\nwait 100\nwindows\n",
        &[false, false, false, true],
    );
    check(true, "foreground off\nkey a\nwait 100\nwindows\n", &[false]);
    check(true, "key a\nwait 100\nwindows\n", &[true]);
    // A second window with default options should be visible without taking focus.
    check(false, "key n\nwait 100\nkey c\nwindows\n", &[false, true]);
    // Resizing keeps a hidden window hidden and inactive.
    check(
        false,
        "resize 400 300\nwait 100\nkey c\nwindows\n",
        &[false],
    );
}
