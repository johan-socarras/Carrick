//! On Windows, puts Carrick's icon and name inside carrick.exe, so the
//! Explorer and the taskbar show them instead of a blank program.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/carrick.ico");
    // Only for a Windows target, and only a Windows host can do it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        icon();
    }
}

#[cfg(windows)]
fn icon() {
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../packaging/carrick.ico")
        .set("ProductName", "Carrick")
        .set("FileDescription", "Carrick, from the terminal")
        .set("CompanyName", "Johan Socarras");
    // The copy of the Microsoft Store has a version of its own.
    println!("cargo:rerun-if-changed=../../packaging/msix/version.txt");
    if std::env::var_os("CARGO_FEATURE_STORE").is_some() {
        let version = std::fs::read_to_string("../../packaging/msix/version.txt").expect("read the version of the Store copy");
        let version = version.trim();
        let number = version.split('.').fold(0u64, |n, part| (n << 16) | part.parse::<u64>().expect("a version is numbers")) << 16;
        resource
            .set("FileVersion", version)
            .set("ProductVersion", version)
            .set_version_info(winresource::VersionInfo::FILEVERSION, number)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, number);
    }
    resource.compile().expect("could not put the icon into carrick.exe");
}
