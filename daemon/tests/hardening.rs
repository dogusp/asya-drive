//! The process protections, in a test binary of their own: they change the whole process, so
//! no other test shares it.

#[cfg(target_os = "linux")]
#[test]
fn core_dumps_are_turned_off() {
    use rustix::process::{DumpableBehavior, Resource, dumpable_behavior, getrlimit};

    asya_drived::hardening::keep_memory_private().unwrap();
    assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
    let now = getrlimit(Resource::Core);
    assert_eq!((now.current, now.maximum), (Some(0), Some(0)));
}

/// Only where systemd is there to start the window, which mounts itself with a setuid program.
#[cfg(target_os = "linux")]
#[test]
fn no_rights_are_gained_where_systemd_starts_the_window() {
    let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
    // The attribute is of one thread, and stays with it for good.
    let gained_none = |address: String| {
        let tried = std::thread::spawn(move || {
            let session = zbus::connection::Builder::address(address.as_str());
            asya_drived::hardening::gain_no_rights(session);
            rustix::thread::no_new_privs().unwrap()
        });
        tried.join().unwrap()
    };
    assert!(!gained_none(bus.address().to_owned()));
    assert!(!gained_none("unix:path=/nonexistent/bus".to_owned()));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _systemd = runtime.block_on(async {
        let systemd = bus.connect().await.unwrap();
        systemd
            .request_name("org.freedesktop.systemd1")
            .await
            .unwrap();
        systemd
    });
    assert!(gained_none(bus.address().to_owned()));
}

#[cfg(target_os = "macos")]
#[test]
fn no_core_file_is_written() {
    use rustix::process::{Resource, getrlimit};

    asya_drived::hardening::keep_memory_private().unwrap();
    let now = getrlimit(Resource::Core);
    assert_eq!((now.current, now.maximum), (Some(0), Some(0)));
}

#[cfg(windows)]
#[test]
fn no_report_of_a_crash_is_written() {
    asya_drived::hardening::keep_memory_private().unwrap();
    assert!(asya_drive_portable::windows::writes_no_crash_reports());
}
