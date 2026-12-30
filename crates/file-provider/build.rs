//! Compiles the link to the extension, on a Mac alone.

fn main() {
    println!("cargo::rerun-if-changed=src/macos/link.m");
    println!("cargo::rerun-if-changed=src/macos/AsyaDriveLink.h");
    #[cfg(target_os = "macos")]
    {
        cc::Build::new()
            .file("src/macos/link.m")
            .flag("-fobjc-arc")
            .flag("-fmodules")
            .flag("-Wall")
            .flag("-Werror=unguarded-availability-new")
            .flag("-mmacosx-version-min=13.0")
            .compile("asya_drive_file_provider_link");
        println!("cargo::rustc-link-lib=framework=Foundation");
        println!("cargo::rustc-link-lib=framework=FileProvider");
        println!("cargo::rustc-link-lib=framework=Security");
    }
}
