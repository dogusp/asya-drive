//! The process protections, in a test binary of their own: they change the whole process, so
//! no other test shares it.

#[cfg(target_os = "linux")]
#[test]
fn core_dumps_are_turned_off() {
    use rustix::process::{DumpableBehavior, dumpable_behavior};

    asya_drived::hardening::keep_memory_private().unwrap();
    assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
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
